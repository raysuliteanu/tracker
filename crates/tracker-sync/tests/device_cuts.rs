//! Device cuts in shared projects (docs/sync-encryption.md, "Device cuts in
//! shared projects"): the owner's device writing record `05` for a removed
//! device of the owner or of a member, finishing one that another device of
//! the owner began, and building it again when the stream grows; rule 1 as
//! that section rewrites it, judged alike whichever a device learns first;
//! a member's devices waiting for the `05`; a retired device, which needs
//! none; and a relay that serves no manifest, a wrong one, or a device key
//! on two lists. Last, a property test: over random writes, syncs,
//! removals, retirements and joins again across three people's devices, with
//! removed devices that keep signing and a relay that delivers late, every
//! live device ends with the same view and verdicts.
//!
//! The relay in process has device lists turned on. Devices are removed and
//! retired by appending list records through its routes, as the removal
//! commands will; what an honest relay never serves comes from `Hostile`.

#![cfg(feature = "sharing")]
#![allow(clippy::expect_used)]

mod support;

use proptest::prelude::*;
use std::{
    cell::RefCell,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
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
    Method, Request, Response, SecretStore as _, SharingError, SyncError, SyncOutcome, Transport,
    TransportError, join_account, sync_once,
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
        returned: false,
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

/// A relay that keeps serving the project stream without its last envelope,
/// one of the removed device, makes the owner's device build a manifest that
/// lacks it, and the relay keep asking for it to be built again. The cut is
/// reported unfinished, the sync goes on, and the next sync writes it.
#[test]
fn a_device_cut_built_from_a_stream_served_late_is_reported_unfinished() {
    let mut party = party();
    let relay = party.relay.clone();
    renamed_by_bob2(&mut party);
    let op = retitle(&party.bob2, &party.bob2, "Not delivered yet");
    let envelope = party.seal(&op, as_device(&party.bob2));
    assert_eq!(party.push_with(&party.bob2, vec![envelope]), 200);
    remove_device(&relay, 2, &mut party.bob, &party.bob2, &[]);

    let lagging = Lagging {
        inner: &relay,
        stream: party.stream(),
        lag: 1,
    };
    let outcome = party.alice.sync(&lagging);
    assert_eq!(outcome.sharing.device_cuts_written, 0);
    match outcome.sharing.unfinished_device_cuts.as_slice() {
        [(project, SharingError::DeviceCutRaced)] => {
            assert_eq!(*project, tracker_core::ProjectId::from_bytes(PROJECT));
        }
        unfinished => panic!("{unfinished:?}"),
    }
    assert!(party.device_cuts().is_empty());

    let outcome = party.alice.sync(&relay);
    assert_eq!(
        outcome.sharing.device_cuts_written, 1,
        "{:?}",
        outcome.sharing.unfinished_device_cuts
    );
    assert_eq!(party.device_cuts().len(), 1);
}

/// Alice removes her second device and Bob his before she shares the
/// project: her device cuts both, with nothing listed, once it creates the
/// roster and adds Bob, and neither signs there.
#[test]
fn devices_removed_before_the_project_is_shared_are_cut_when_it_is() {
    let relay = InProcess::new().with_device_list();
    let mut alice = account(&relay, 1);
    add_task(&mut alice.store, PROJECT, "Write the script");
    alice.sync(&relay);
    let alice2 = second_device(&relay, 1);
    let mut bob = invitee(&relay, 2);
    let bob2 = second_device(&relay, 2);
    let mut carol = invitee(&relay, 3);
    remove_device(&relay, 1, &mut alice, &alice2, &[]);
    remove_device(&relay, 2, &mut bob, &bob2, &[]);
    alice.invite(&relay, &bob.code()).expect("invite Bob");
    bob.accept_from(&relay, &alice.code()).expect("Bob accepts");
    alice.invite(&relay, &carol.code()).expect("invite Carol");
    carol
        .accept_from(&relay, &alice.code())
        .expect("Carol accepts");
    for device in [&mut alice, &mut bob, &mut carol] {
        device.sync(&relay);
    }
    alice.sync(&relay);
    let stream = alice.stream(&relay);
    let mut party = Party {
        relay: relay.clone(),
        stream,
        alice,
        alice2,
        bob,
        bob2,
        carol,
    };
    let mut cuts = party.device_cuts();
    cuts.sort_by_key(|(account, device, _)| (*account.as_bytes(), *device.as_bytes()));
    let mut expected = vec![
        (party.alice.account(), device_id(&party.alice2), 0),
        (party.bob.account(), device_id(&party.bob2), 0),
    ];
    expected.sort_by_key(|(account, device, _)| (*account.as_bytes(), *device.as_bytes()));
    assert_eq!(cuts, expected);

    let (owner, stream) = (party.owner(), party.stream());
    for (removed, title) in [
        (0, "From Alice's removed device"),
        (1, "From Bob's removed device"),
    ] {
        let signer = if removed == 0 {
            &party.alice2
        } else {
            &party.bob2
        };
        let op = retitle(&party.carol, signer, title);
        let envelope = party.seal(&op, as_device(signer));
        assert_ne!(party.push_with(&party.bob, vec![envelope.clone()]), 200);
        relay.inject(*owner.as_bytes(), *stream.as_bytes(), &[envelope]);
    }
    for device in [&mut party.alice, &mut party.bob, &mut party.carol] {
        let outcome = device.sync(&relay);
        assert!(outcome.pull.faults.is_empty(), "{:?}", outcome.pull.faults);
        assert_eq!(title(device), "Write the script");
    }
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
    let refused = sync_once(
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
    join_account(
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

// Older clients ("Older clients"): this version is the Stage 1 client. It
// verifies a keyring generation on another account's list and reads on,
// stops reading that list at a type it lacks, and keeps and skips the
// keyring types of Stage 2.

/// Bob's list as the relay holds it, then `records` signed by Bob's account
/// key after it, as a relay that keeps Stage 2's records would serve them.
fn after_bobs_list(party: &Party, records: Vec<Vec<u8>>) -> (u64, Vec<DeviceListEntry>) {
    let mut chain = relay_list(&party.relay, &party.bob, 2);
    let verified = chain.head().get();
    let bob = AccountSecrets::from_phrase(&phrase(2));
    let mut entries = Vec::new();
    for record in records {
        let placeholder = DeviceListRecord::Retire {
            device_id: DeviceId::from_bytes([0; 16]),
            time: 0,
        };
        let mut entry = list_entry(&chain, placeholder, |frame| {
            bob.sign_device_certificate(frame)
        });
        entry.record = tracker_proto::DeviceListRecordBytes::try_from(record).expect("record");
        entry.sig = DeviceListSignature::from_bytes(
            bob.sign_device_certificate(&entry.signature_frame().expect("frame")),
        );
        // An unknown type does not verify, and nothing after it is read.
        let _ = chain.append(&entry, &Ed25519);
        entries.push(entry);
    }
    (verified, entries)
}

fn serve_on_bobs_list(party: &mut Party, entries: Vec<DeviceListEntry>) -> Hostile {
    let hostile = party.hostile();
    let bob = party.bob.account();
    hostile
        .extra_list_entries
        .lock()
        .expect("lock")
        .extend(entries.into_iter().map(|entry| (bob, entry)));
    hostile
}

#[test]
fn a_generation_on_another_accounts_list_is_verified_and_read_on() {
    let mut party = party();
    let generation = DeviceListRecord::Generation {
        generation: 1,
        key_check: tracker_proto::KeyCheck::from_bytes([3; 32]),
        time: 1_800_000_000,
    };
    let added = add_record_bytes(DeviceId::from_bytes([7; 16]), [8; 32]);
    let (verified, entries) =
        after_bobs_list(&party, vec![generation.encode().into_bytes(), added]);
    let hostile = serve_on_bobs_list(&mut party, entries);

    let outcome = party.alice.sync(&hostile);

    assert!(
        outcome.sharing.device_list_faults.is_empty(),
        "{:?}",
        outcome.sharing.device_list_faults
    );
    assert!(
        outcome.sharing.faults.is_empty(),
        "{:?}",
        outcome.sharing.faults
    );
    let bob = tracker_core::SyncAccountId::from_bytes(*party.bob.account().as_bytes());
    assert_eq!(
        party.alice.store.device_list_head(bob).expect("head"),
        verified + 2,
        "the generation and the entry after it are stored"
    );
}

#[test]
fn an_unknown_type_on_another_accounts_list_stops_its_reading_and_needs_an_upgrade() {
    let mut party = party();
    let relay = party.relay.clone();
    let added = add_record_bytes(DeviceId::from_bytes([7; 16]), [8; 32]);
    let (verified, entries) = after_bobs_list(&party, vec![vec![0x07, 1, 2, 3], added]);
    let hostile = serve_on_bobs_list(&mut party, entries);
    add_task(&mut party.carol.store, PROJECT, "Carol's task");
    party.carol.sync(&relay);

    let outcome = party.alice.sync(&hostile);

    let bob = tracker_core::SyncAccountId::from_bytes(*party.bob.account().as_bytes());
    assert!(
        outcome
            .sharing
            .device_list_faults
            .iter()
            .any(|(account, error)| *account == bob
                && matches!(error, SyncError::UpgradeNeeded(_))),
        "{:?}",
        outcome.sharing.device_list_faults
    );
    assert_eq!(
        party.alice.store.device_list_head(bob).expect("head"),
        verified,
        "nothing from the unknown type on is stored"
    );
    // Only the reading of that list stops: the project syncs on.
    assert!(outcome.pull.faults.is_empty(), "{:?}", outcome.pull.faults);
    assert!(
        party
            .alice
            .titles(PROJECT)
            .contains(&"Carol's task".to_owned())
    );
}

/// An `01` record's bytes, for a list that a test builds by hand.
fn add_record_bytes(device: DeviceId, key: [u8; 32]) -> Vec<u8> {
    DeviceListRecord::Add {
        device_id: device,
        device_key: DeviceKey::from_bytes(key),
        time: 1_800_000_000,
    }
    .encode()
    .into_bytes()
}

#[test]
fn the_keyring_types_of_stage_2_are_kept_and_skipped() {
    let mut party = party();
    let relay = party.relay.clone();
    let id = *device_id(&party.alice2).as_bytes();
    let generation = 1_u32.to_be_bytes();
    // Bodies in the forms of "Keyring generations" and "Raising the epoch of
    // a shared project"; this version reads none of them.
    let records = [
        [&[0x0A][..], &id, &[1], &[4; 64]].concat(),
        [
            &[0x0B][..],
            &generation,
            &id,
            &[1],
            &[5; 32],
            &[0, 4],
            &[6; 4],
            &[7; 72],
        ]
        .concat(),
        [&[0x0C][..], &generation, &[8; 72]].concat(),
        [&[0x0D][..], &PROJECT, &2_u32.to_be_bytes(), &[9; 32]].concat(),
    ];
    for record in &records {
        append_keyring_record(&relay, &party.alice2, record);
    }
    // A device name after them, which this version reads.
    let name = [&[0x09][..], &id, &[6], b"laptop"].concat();
    append_keyring_record(&relay, &party.alice2, &name);
    add_task(
        &mut party.alice2.store,
        PROJECT,
        "After the Stage 2 records",
    );
    party.alice2.sync(&relay);

    let outcome = party.alice.sync(&relay);

    assert!(outcome.pull.faults.is_empty(), "{:?}", outcome.pull.faults);
    assert!(
        outcome.sharing.faults.is_empty(),
        "{:?}",
        outcome.sharing.faults
    );
    let types = party.alice.keyring_types();
    assert!(
        types
            .windows(5)
            .any(|run| run == [0x0A, 0x0B, 0x0C, 0x0D, 0x09]),
        "kept in order, and the cursor went past them: {types:?}"
    );
    assert!(
        party
            .alice
            .titles(PROJECT)
            .contains(&"After the Stage 2 records".to_owned())
    );
}

// Live devices end alike: a property test over writes, syncs in every order,
// removals (with the device being removed pushing before, during and after),
// retirements, joins again and the owner's device cuts, with Alice's three
// devices, Bob's two and Carol's one, a relay that delivers the project late
// to some devices, and removed devices that keep signing with the relay's or
// a member's help.

/// Serves the project stream without its last `lag` entries: a relay that
/// delivers to one device later than to another.
struct Lagging<'a> {
    inner: &'a InProcess,
    stream: StreamId,
    lag: usize,
}

impl Transport for Lagging<'_> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        let pulled = (request.method == Method::Get)
            .then(|| after(&request.path))
            .flatten()
            .filter(|(base, _)| base.ends_with(&format!("streams/{}", self.stream)))
            .map(|(_, from)| from);
        let Some(from) = pulled.filter(|_| self.lag > 0) else {
            return self.inner.send(request);
        };
        let mut response = self.inner.send(request)?;
        if response.status != 200 {
            return Ok(response);
        }
        let mut page: Pull = from_json(&response.body).expect("pull");
        let kept = page.entries.len().saturating_sub(self.lag);
        page.entries.truncate(kept);
        page.head = page
            .entries
            .last()
            .map_or(Sequence::new(from).expect("a cursor"), |entry| entry.seq);
        response.body = serde_json::to_vec(&page).expect("JSON");
        Ok(response)
    }
}

/// Before the first append to the device list, which is the removal's `02`,
/// the device being removed adds a task and syncs: it pushes while the
/// removal is under way. The new op's ID is left in `added`.
struct PushesDuring<'a> {
    inner: &'a InProcess,
    target: RefCell<Option<(&'a mut Device, [u8; 16], String)>>,
    added: RefCell<Option<OpId>>,
}

impl Transport for PushesDuring<'_> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        if request.method == Method::Post
            && request.path == "/v1/device-list"
            && let Some((device, project, title)) = self.target.borrow_mut().take()
        {
            *self.added.borrow_mut() = Some(add_and_find(device, project, &title));
            device.sync(self.inner);
        }
        self.inner.send(request)
    }
}

/// Adds a task as the CLI would, and returns its op's ID.
fn add_and_find(device: &mut Device, project: [u8; 16], title: &str) -> OpId {
    let outbox = |device: &Device| -> Vec<OpId> {
        device
            .store
            .outbox()
            .expect("outbox")
            .into_iter()
            .map(|entry| entry.op.id)
            .collect()
    };
    let before = outbox(device);
    add_task(&mut device.store, project, title);
    outbox(device)
        .into_iter()
        .find(|op| !before.contains(op))
        .expect("the new op")
}

/// A `task.add` of `title` in `project`, as `by`'s device, never committed.
fn task_add(by: &Device, project: [u8; 16], title: &str) -> Op {
    let view = by.store.load_summary().expect("view");
    let (_, id) = by.store.local_identity().expect("read").expect("id");
    tracker_core::add_task(
        &view,
        tracker_core::AddTask {
            project: tracker_core::ProjectId::from_bytes(project),
            task: TaskId::from_bytes(new_id()),
            title: title.to_owned(),
            notes: None,
            due: None,
            priority: None,
            labels: Default::default(),
            assignee: None,
            created: now(),
            recurrence: None,
        },
        OpMeta {
            id: OpId::from_bytes(new_id()),
            device: id,
            actor: ActorId::from_bytes(*by.person().as_bytes()),
            hlc: Hlc::new(now(), 0, id),
        },
    )
    .expect("task.add")
}

/// Whether a device can sync, as the relay's list has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Standing {
    Live,
    /// `told` once the device has synced and found its removal.
    Removed {
        told: bool,
    },
    Retired,
}

/// A task that a device added while live, or while removed and not yet
/// told: where it went, its wire op ID, and whether it may never reach the
/// relay because its device was removed first.
struct Written {
    title: String,
    slot: usize,
    project: [u8; 16],
    owner: SyncAccountId,
    stream: StreamId,
    wire: WireOpId,
    may_stay_local: bool,
}

/// One step. Slots 0 to 2 are Alice's devices, 3 and 4 Bob's, 5 Carol's.
/// A slot that joins again keeps its store under a new device ID.
#[derive(Clone, Copy, Debug)]
enum Step {
    /// The device adds a task to the shared project or to its Inbox.
    Write {
        slot: usize,
        shared: bool,
    },
    /// The device syncs through a relay that holds back the last `lag`
    /// entries of the project stream.
    Sync {
        slot: usize,
        lag: usize,
    },
    /// A device of Alice (`bob` false) or Bob removes another of theirs,
    /// which, with `during`, first pushes a task of its own to the shared
    /// project (`Some(true)`) or its Inbox.
    Remove {
        bob: bool,
        by: usize,
        target: usize,
        during: Option<bool>,
    },
    Retire(usize),
    /// The `pick`th removed or retired device joins again with the phrase.
    JoinAgain(usize),
    /// The `pick`th removed device signs a task that the relay stores past
    /// its checks: in its account's Inbox, or in the shared project once the
    /// roster cuts that device.
    Inject {
        pick: usize,
        shared: bool,
    },
    /// The `pick`th removed device signs a task in the shared project, and a
    /// live device of its account pushes it through the relay's checks.
    MemberPush(usize),
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        3 => (0..6usize, any::<bool>()).prop_map(|(slot, shared)| Step::Write { slot, shared }),
        4 => (0..6usize, 0..3usize).prop_map(|(slot, lag)| Step::Sync { slot, lag }),
        2 => (any::<bool>(), 0..3usize, 0..3usize, proptest::option::of(any::<bool>())).prop_map(
            |(bob, by, target, during)| Step::Remove {
                bob,
                by,
                target,
                during
            }
        ),
        1 => (0..5usize).prop_map(Step::Retire),
        1 => (0..4usize).prop_map(Step::JoinAgain),
        1 => (0..4usize, any::<bool>()).prop_map(|(pick, shared)| Step::Inject { pick, shared }),
        1 => (0..4usize).prop_map(Step::MemberPush),
    ]
}

fn seed(slot: usize) -> u8 {
    match slot {
        0..=2 => 1,
        3 | 4 => 2,
        _ => 3,
    }
}

/// The slots of the account that `slot` belongs to.
fn same_account(slot: usize) -> std::ops::Range<usize> {
    match slot {
        0..=2 => 0..3,
        3 | 4 => 3..5,
        _ => 5..6,
    }
}

/// A project's task titles on one device, and the wire op IDs of the stream
/// entries it rejected.
type Seen = (Vec<String>, Vec<WireOpId>);

struct World {
    relay: InProcess,
    owner: SyncAccountId,
    stream: StreamId,
    devices: Vec<Device>,
    standing: Vec<Standing>,
    /// Alice's and Bob's Inbox streams.
    inboxes: [StreamId; 2],
    /// Wire op IDs in the project stream and in Alice's and Bob's Inboxes.
    project_ids: tracker_crypto::ProjectOpIdKey,
    inbox_ids: [tracker_crypto::ProjectOpIdKey; 2],
    written: Vec<Written>,
    /// Tasks that a device added and that stay on it alone, by slot.
    local_only: Vec<Vec<String>>,
    /// Tasks that a member pushed for a removed device, and whether the
    /// relay took them.
    pushed: Vec<(String, bool)>,
    hostile: usize,
}

impl World {
    fn new() -> Self {
        let party = party();
        let alice3 = second_device(&party.relay, 1);
        let Party {
            relay,
            stream,
            alice,
            alice2,
            bob,
            bob2,
            carol,
        } = party;
        let mut devices = vec![alice, alice2, alice3, bob, bob2, carol];
        for device in &mut devices {
            device.sync(&relay);
        }
        let inbox = |device: &mut Device| {
            let (stream, _) = device
                .engine(&relay)
                .project_key(&INBOX, KeyEpoch::FIRST)
                .expect("the Inbox");
            StreamId::from_bytes(stream)
        };
        let inboxes = [inbox(&mut devices[0]), inbox(&mut devices[3])];
        let ids = |device: &Device| {
            secrets(device.home.path())
                .load()
                .expect("load")
                .expect("secrets")
                .op_id_key
        };
        let owner = devices[0].account();
        World {
            project_ids: ids(&devices[0]).for_stream(stream.as_bytes()),
            inbox_ids: [
                ids(&devices[0]).for_stream(inboxes[0].as_bytes()),
                ids(&devices[3]).for_stream(inboxes[1].as_bytes()),
            ],
            relay,
            owner,
            stream,
            devices,
            standing: vec![Standing::Live; 6],
            inboxes,
            written: Vec::new(),
            local_only: vec![Vec::new(); 6],
            pushed: Vec::new(),
            hostile: 0,
        }
    }

    fn live(&self, slot: usize) -> bool {
        self.standing[slot] == Standing::Live
    }

    fn live_of(&self, slot: usize) -> Option<usize> {
        same_account(slot).find(|other| self.live(*other))
    }

    /// The project, the stream's owner and the stream that a task of `slot`
    /// in the shared project or in its Inbox goes to.
    fn target(&self, slot: usize, shared: bool) -> ([u8; 16], SyncAccountId, StreamId) {
        if shared {
            (PROJECT, self.owner, self.stream)
        } else {
            let account = usize::from(slot >= 3);
            (INBOX, self.devices[slot].account(), self.inboxes[account])
        }
    }

    fn wire(&self, stream: StreamId, op: OpId) -> WireOpId {
        let key = if stream == self.stream {
            &self.project_ids
        } else if stream == self.inboxes[0] {
            &self.inbox_ids[0]
        } else {
            &self.inbox_ids[1]
        };
        WireOpId::from_bytes(key.wire_op_id(op.as_bytes()))
    }

    fn accepted(&self, owner: SyncAccountId, stream: StreamId, wire: WireOpId) -> bool {
        self.relay
            .entries(*owner.as_bytes(), *stream.as_bytes())
            .iter()
            .any(|entry| entry.envelope.op_id == wire)
    }

    fn record(&mut self, slot: usize, shared: bool, title: String, op: OpId, local: bool) {
        let (project, owner, stream) = self.target(slot, shared);
        if local {
            self.local_only[slot].push(title.clone());
        }
        self.written.push(Written {
            title,
            slot,
            project,
            owner,
            stream,
            wire: self.wire(stream, op),
            may_stay_local: local,
        });
    }

    fn write(&mut self, slot: usize, shared: bool) {
        // Carol has no Inbox stream that anyone else reads.
        if self.standing[slot] == Standing::Retired || (slot == 5 && !shared) {
            return;
        }
        let title = format!("Task {} by slot {slot}", self.written.len());
        let (project, _, _) = self.target(slot, shared);
        let op = add_and_find(&mut self.devices[slot], project, &title);
        let local = matches!(self.standing[slot], Standing::Removed { .. });
        self.record(slot, shared, title, op, local);
    }

    fn try_sync(&mut self, slot: usize, relay: &impl Transport) -> Result<SyncOutcome, SyncError> {
        let device = &mut self.devices[slot];
        sync_once(
            &mut device.store,
            relay,
            &secrets(device.home.path()),
            &mut random(),
            now(),
            None,
        )
    }

    fn sync(&mut self, slot: usize, lag: usize) {
        let relay = self.relay.clone();
        match self.standing[slot] {
            Standing::Live => {
                let lagging = Lagging {
                    inner: &relay,
                    stream: self.stream,
                    lag,
                };
                if let Err(error) = self.try_sync(slot, &lagging) {
                    panic!("slot {slot}, live, failed to sync: {error}");
                }
            }
            Standing::Removed { told: false } => {
                let refused = self.try_sync(slot, &relay);
                assert!(
                    matches!(refused, Err(SyncError::DeviceRemoved { .. })),
                    "slot {slot}, removed: {refused:?}"
                );
                self.standing[slot] = Standing::Removed { told: true };
            }
            Standing::Removed { told: true } | Standing::Retired => {}
        }
    }

    fn remove(&mut self, by: usize, target: usize, during: Option<bool>) {
        if by == target
            || !self.live(by)
            || matches!(self.standing[target], Standing::Removed { .. })
        {
            return;
        }
        let relay = self.relay.clone();
        let removed = device_id(&self.devices[target]);
        let shared = during.unwrap_or(false);
        let during = during.is_some() && self.live(target);
        let title = format!(
            "Task {} by slot {target}, during its removal",
            self.written.len()
        );
        let (project, _, _) = self.target(target, shared);
        let (low, high) = (by.min(target), by.max(target));
        let (left, right) = self.devices.split_at_mut(high);
        let (lower, higher) = (&mut left[low], &mut right[0]);
        let (remover, removing) = if by < target {
            (lower, higher)
        } else {
            (higher, lower)
        };
        let pushing = PushesDuring {
            inner: &relay,
            target: RefCell::new(during.then(|| (removing, project, title.clone()))),
            added: RefCell::new(None),
        };
        let outcome = remover
            .engine(&pushing)
            .remove_device(
                tracker_core::DeviceId::from_bytes(*removed.as_bytes()),
                &phrase(seed(by)),
                &mut random(),
                now(),
            )
            .expect("removed");
        assert!(
            matches!(outcome, tracker_sync::DeviceRemoval::Removed { .. }),
            "{outcome:?}"
        );
        let added = pushing.added.into_inner();
        if let Some(op) = added {
            self.record(target, shared, title, op, false);
        }
        // A retired device has turned its sync off, and learns nothing more.
        let told = self.standing[target] == Standing::Retired;
        self.standing[target] = Standing::Removed { told };
        // What the relay had not taken by now stays on that device alone.
        for index in 0..self.written.len() {
            let written = &self.written[index];
            if written.slot == target
                && !written.may_stay_local
                && !self.accepted(written.owner, written.stream, written.wire)
            {
                let title = written.title.clone();
                self.written[index].may_stay_local = true;
                self.local_only[target].push(title);
            }
        }
    }

    fn retire(&mut self, slot: usize) {
        let others_live = same_account(slot).any(|other| other != slot && self.live(other));
        if !self.live(slot) || (slot < 3 && !others_live) {
            return;
        }
        let relay = self.relay.clone();
        let retired = self.devices[slot]
            .engine(&relay)
            .retire_device(&mut random(), now())
            .expect("retired");
        assert!(
            matches!(retired, tracker_sync::Retirement::Retired { unsent: 0, .. }),
            "{retired:?}"
        );
        self.standing[slot] = Standing::Retired;
    }

    /// The `pick`th slot, among those that `keep` keeps, if any.
    fn pick(&self, pick: usize, keep: impl Fn(Standing) -> bool) -> Option<usize> {
        let slots: Vec<usize> = (0..5).filter(|slot| keep(self.standing[*slot])).collect();
        (!slots.is_empty()).then(|| slots[pick % slots.len()])
    }

    fn join_again(&mut self, pick: usize) {
        let Some(slot) = self.pick(pick, |standing| standing != Standing::Live) else {
            return;
        };
        if self.standing[slot] == (Standing::Removed { told: false }) {
            self.sync(slot, 0);
        }
        let relay = self.relay.clone();
        let device = &mut self.devices[slot];
        let file = secrets(device.home.path());
        join_account(
            &mut device.store,
            &relay,
            &mut random(),
            enroll(&phrase(seed(slot)), &file),
        )
        .expect("joined again");
        self.standing[slot] = Standing::Live;
        self.sync(slot, 0);
    }

    /// Whether the roster that the relay holds cuts `device` of `account`.
    fn cut(&mut self, account: SyncAccountId, device: DeviceId) -> bool {
        let relay = self.relay.clone();
        let owner = self.live_of(0).expect("Alice keeps a live device");
        records(&relay_roster(&relay, &mut self.devices[owner]))
            .into_iter()
            .any(|record| {
                matches!(
                    record,
                    RosterRecord::DeviceCut { account_id, device_id, .. }
                        if account_id == account && device_id == device
                )
            })
    }

    /// Seals `op` for the stream of `project` that `owner` owns, with the
    /// keys of `keys_from`, a live device, and signs it as `signer`.
    fn seal(
        &mut self,
        keys_from: usize,
        project: [u8; 16],
        owner: SyncAccountId,
        op: &Op,
        (device, signing): (DeviceId, DeviceSigningKey),
    ) -> Envelope {
        let relay = self.relay.clone();
        let (_, _, stream) = self.target(keys_from, project == PROJECT);
        let op_id = self.wire(stream, op.id);
        let engine = self.devices[keys_from].engine(&relay);
        let (_, key) = engine
            .project_key(&project, KeyEpoch::FIRST)
            .expect("the project's key");
        let header = EnvelopeHeader {
            account: owner,
            stream,
            op_id,
            key_epoch: 1,
            device,
        };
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
            device,
            ciphertext,
            sig,
        }
    }

    fn inject(&mut self, pick: usize, shared: bool) {
        let Some(slot) = self.pick(pick, |standing| {
            matches!(standing, Standing::Removed { .. })
        }) else {
            return;
        };
        let Some(keys_from) = self.live_of(slot) else {
            return;
        };
        let signer = as_device(&self.devices[slot]);
        // A relay that holds such an envelope before the cut could never
        // take the cut, so a dishonest relay adds one only after it.
        if shared && !self.cut(self.devices[slot].account(), signer.0) {
            return;
        }
        let (project, owner, stream) = self.target(slot, shared);
        let op = task_add(
            &self.devices[slot],
            project,
            &format!("Hostile {}", self.hostile),
        );
        self.hostile += 1;
        let envelope = self.seal(keys_from, project, owner, &op, signer);
        self.relay
            .inject(*owner.as_bytes(), *stream.as_bytes(), &[envelope]);
    }

    fn member_push(&mut self, pick: usize) {
        let Some(slot) = self.pick(pick, |standing| {
            matches!(standing, Standing::Removed { .. })
        }) else {
            return;
        };
        let Some(pusher) = self.live_of(slot) else {
            return;
        };
        let signer = as_device(&self.devices[slot]);
        let account = self.devices[slot].account();
        let cut = self.cut(account, signer.0);
        let title = format!("Pushed {}", self.pushed.len());
        let op = task_add(&self.devices[slot], PROJECT, &title);
        let envelope = self.seal(pusher, PROJECT, self.owner, &op, signer);
        let path = if account == self.owner {
            format!("/v1/streams/{}/ops", self.stream)
        } else {
            format!("/v1/accounts/{}/streams/{}/ops", self.owner, self.stream)
        };
        let status = push_to(&self.relay, &self.devices[pusher], path, vec![envelope]);
        // The relay enforces the owner's device manifest in her own streams
        // at once, and a member's removal only from the owner's `05`.
        let takes = account != self.owner && !cut;
        assert_eq!(status == 200, takes, "{title} by slot {slot}: {status}");
        self.pushed.push((title, status == 200));
    }

    /// `project` on `slot`: its titles but those that stay on that device
    /// alone, and what it rejected in `stream`.
    fn seen(&self, slot: usize, project: [u8; 16], stream: StreamId) -> Seen {
        let device = &self.devices[slot];
        let mut titles: Vec<String> = device
            .store
            .load_summary()
            .expect("view")
            .tasks
            .values()
            .filter(|task| *task.project.as_bytes() == project)
            .map(|task| task.title.clone())
            .filter(|title| !self.local_only[slot].contains(title))
            .collect();
        titles.sort();
        let wire = |json: String| {
            from_json::<Envelope>(json.as_bytes())
                .expect("envelope")
                .op_id
        };
        let mut rejected: Vec<WireOpId> = device
            .store
            .rejected_envelopes(stream.as_bytes())
            .expect("rejected")
            .into_iter()
            .map(|(_, json)| wire(json))
            .chain(
                device
                    .store
                    .cut_rejected_envelopes(stream.as_bytes())
                    .expect("cut rejected")
                    .into_iter()
                    .map(|(_, json)| wire(json)),
            )
            .collect();
        rejected.sort();
        rejected.dedup();
        (titles, rejected)
    }
}

fn live_devices_end_alike(steps: &[Step]) {
    let mut world = World::new();
    for step in steps {
        match *step {
            Step::Write { slot, shared } => world.write(slot, shared),
            Step::Sync { slot, lag } => world.sync(slot, lag),
            Step::Remove {
                bob,
                by,
                target,
                during,
            } => {
                let (base, size) = if bob { (3, 2) } else { (0, 3) };
                world.remove(base + by % size, base + target % size, during);
            }
            Step::Retire(slot) => world.retire(slot),
            Step::JoinAgain(pick) => world.join_again(pick),
            Step::Inject { pick, shared } => world.inject(pick, shared),
            Step::MemberPush(pick) => world.member_push(pick),
        }
    }

    // Every live device syncs with the relay as it is, until nothing changes.
    let relay = world.relay.clone();
    let live: Vec<usize> = (0..6).filter(|slot| world.live(*slot)).collect();
    let mut last = Vec::new();
    for _ in 0..4 {
        last.clear();
        for &slot in &live {
            let outcome = world.try_sync(slot, &relay);
            last.push((
                slot,
                outcome.unwrap_or_else(|error| panic!("slot {slot}: {error}")),
            ));
        }
    }
    for (slot, outcome) in &last {
        assert!(
            outcome.pull.faults.is_empty(),
            "slot {slot}: {:?}",
            outcome.pull.faults
        );
        let sharing = &outcome.sharing;
        assert!(
            sharing.faults.is_empty(),
            "slot {slot}: {:?}",
            sharing.faults
        );
        assert!(
            sharing.device_list_faults.is_empty(),
            "slot {slot}: {:?}",
            sharing.device_list_faults
        );
        assert!(
            sharing.unfinished_device_cuts.is_empty(),
            "slot {slot}: {:?}",
            sharing.unfinished_device_cuts
        );
        assert!(
            sharing.waiting_for_device_cuts.is_empty() && sharing.waiting_for_keys.is_empty(),
            "slot {slot} waits"
        );
        assert!(
            outcome.device_changes.waiting.is_empty(),
            "slot {slot}: a removal waits"
        );
    }

    // The same project and verdicts on every live device of every person,
    // and the same Inbox on every live device of one account.
    let project: Vec<(usize, Seen)> = live
        .iter()
        .map(|&slot| (slot, world.seen(slot, PROJECT, world.stream)))
        .collect();
    let (first, expected) = &project[0];
    for (slot, seen) in &project[1..] {
        assert_eq!(
            seen, expected,
            "slot {slot}'s project differs from slot {first}'s"
        );
    }
    for (account, slots) in [(0, 0..3), (1, 3..5)] {
        let inbox: Vec<(usize, Seen)> = slots
            .filter(|slot| world.live(*slot))
            .map(|slot| (slot, world.seen(slot, INBOX, world.inboxes[account])))
            .collect();
        for pair in inbox.windows(2) {
            assert_eq!(
                pair[1].1, pair[0].1,
                "slot {}'s Inbox differs from slot {}'s",
                pair[1].0, pair[0].0
            );
        }
    }

    // What a live device wrote and sent counts; what the relay never took,
    // because its device was removed first, is on no other device; nothing
    // that a manifest or a device cut lacks counts.
    for written in &world.written {
        let accepted = world.accepted(written.owner, written.stream, written.wire);
        let readers: Vec<usize> = live
            .iter()
            .copied()
            .filter(|slot| {
                written.project == PROJECT || same_account(*slot).contains(&written.slot)
            })
            .collect();
        for slot in readers {
            let stream = if written.project == PROJECT {
                world.stream
            } else {
                written.stream
            };
            let (titles, _) = world.seen(slot, written.project, stream);
            let shown = titles.contains(&written.title);
            if accepted {
                assert!(
                    shown,
                    "{} was sent and is lost on slot {slot}",
                    written.title
                );
            } else {
                assert!(
                    written.may_stay_local,
                    "{}, by a live device, never reached the relay",
                    written.title
                );
                assert!(!shown, "{} counts on slot {slot} unsent", written.title);
            }
        }
    }
    for &slot in &live {
        let (titles, _) = world.seen(slot, PROJECT, world.stream);
        for (title, taken) in &world.pushed {
            assert_eq!(titles.contains(title), *taken, "{title} on slot {slot}");
        }
        for (project, stream) in [(PROJECT, world.stream), (INBOX, world.inboxes[0])] {
            let stream = if slot >= 3 && project == INBOX {
                world.inboxes[1]
            } else {
                stream
            };
            let (titles, _) = world.seen(slot, project, stream);
            assert!(
                !titles.iter().any(|title| title.starts_with("Hostile")),
                "slot {slot} applied what a removed device signed after its removal: {titles:?}"
            );
        }
    }
}

proptest! {
    // Each case enrolls six devices of three people and runs removals on
    // them: a few cases keep `just ci` quick, as the tests above cover each
    // step. A fixed seed runs the same cases each time, so that a failure in
    // CI can be run again here; another seed explores other cases.
    #![proptest_config(ProptestConfig {
        rng_seed: proptest::test_runner::RngSeed::Fixed(315),
        ..ProptestConfig::with_cases(12)
    })]

    #[test]
    fn live_devices_end_alike_after_removals_retirements_and_joins_again(
        steps in proptest::collection::vec(step(), 4..20),
    ) {
        live_devices_end_alike(&steps);
    }
}
