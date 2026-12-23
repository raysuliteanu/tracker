//! Removing a member, as every device receives it (docs/sync-encryption.md,
//! "Removing a member"; ADR 0019): the verdicts for envelopes of closed
//! epochs, waiting for a cut, checking applied envelopes again when one
//! arrives, manifests a relay got wrong, key updates and each of the
//! recipient's checks, invitations that hold fewer epochs, a removed member
//! invited again, and the removed member's own device.
//!
//! The owner's removal procedure is built by hand here from the crates'
//! primitives: the new key in the owner's keyring, key updates, the removal
//! record, the manifest and the cut. The in-process relay accepts removal and
//! cut records on the roster; its routes for manifests and key updates are
//! stood in for by `RemovalRelay` (tests/support/removal.rs).

#![cfg(feature = "sharing")]
#![allow(clippy::expect_used)]

mod support;

use std::sync::{Arc, Mutex};

use support::{BeforeFirstPush, add_task, random, removal::RemovalRelay, secrets, sharing::*};
use tracker_core::{ActorId, Hlc, Op, OpId, OpMeta, TaskPatch, set_task_fields};
use tracker_crypto::{
    EpochKeys, InvitationContent, InvitationHeader, KeyEpoch, KeyUpdateContent, KeyUpdateHeader,
    KeyringRecord, ProjectKey, SealedKeyUpdate,
};
use tracker_proto::{
    Ciphertext, DeviceId, Entry, Envelope, EnvelopeDigest, EnvelopeHeader, EnvelopeSignature,
    InvalidManifest, Invitation, InvitationId, InvitationSignature, KemAlg, KemCiphertext,
    KemKeyHash, KeyUpdate, KeyUpdateId, KeyUpdateSignature, Pull, RosterEntry, RosterPush,
    RosterRecord, RosterSignature, Sequence, StreamId, SyncAccountId, VERSION, WireOpId, from_json,
    manifest_hash,
};
use tracker_sync::{
    DeviceSecrets, KeyUpdateFault, Method, Request, Response, RosterFault, SecretStore,
    SenderCheck, SyncError, Transport, TransportError,
};

/// The content key of `epoch` from 2 on, which the tests' owner makes.
fn key(epoch: u32) -> [u8; 32] {
    [0x40 + u8::try_from(epoch).expect("small"); 32]
}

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

/// Alice owns `PROJECT` with one task; Bob and Carol accepted, and Dave too
/// if asked for. The roster epoch is `epoch`.
struct Party {
    relay: RemovalRelay,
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
    let relay = RemovalRelay::new(sharing_relay());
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
        relay,
        stream,
        epoch: first,
        alice,
        bob: members.next().expect("Bob"),
        carol: members.next().expect("Carol"),
        dave: members.next(),
    }
}

/// Appends the owner's key for `epoch` to its keyring, as step 2 of a
/// removal does.
fn append_owner_key(relay: &RemovalRelay, owner: &Device, stream: StreamId, epoch: u32) {
    let record = KeyringRecord::ProjectKey {
        project_id: PROJECT,
        stream: *stream.as_bytes(),
        epoch: KeyEpoch::new(epoch).expect("epoch"),
        key: ProjectKey::from_bytes(key(epoch)),
    };
    append_keyring_record(relay, owner, &record.encode());
}

impl Party {
    fn owner(&self) -> SyncAccountId {
        self.alice.account()
    }

    /// Appends an entry with `record`, signed by Alice's device.
    fn append(&mut self, record: RosterRecord) {
        let roster = relay_roster(&self.relay, &mut self.alice);
        let head = roster.entries.last().expect("entries");
        let mut entry = RosterEntry {
            v: VERSION,
            owner: head.owner,
            stream: head.stream,
            index: head.index.next().expect("index"),
            prev: head.chain_hash().expect("hash"),
            device: device_id(&self.alice),
            record: record.encode(),
            sig: RosterSignature::from_bytes([0; 64]),
        };
        entry.sig = RosterSignature::from_bytes(
            keys(&self.alice)
                .device
                .sign(&entry.signature_frame().expect("frame")),
        );
        let token = sign_in(&self.relay, &self.alice);
        let _: RosterEntry = call(
            &self.relay,
            Method::Post,
            &format!(
                "/v1/accounts/{}/streams/{}/roster",
                self.owner(),
                self.stream
            ),
            Some(serde_json::to_vec(&RosterPush {
                entry,
                if_head: head.index,
            })),
            Some(&token),
        )
        .expect("appended");
    }

    /// Alice's key for the next epoch, in her keyring.
    fn new_key(&mut self) {
        append_owner_key(&self.relay, &self.alice, self.stream, self.epoch + 1);
    }

    /// The removal record for `account`, which raises the roster epoch.
    fn remove(&mut self, account: SyncAccountId) {
        self.append(RosterRecord::Remove {
            account_id: account,
            new_epoch: self.epoch + 1,
        });
        self.epoch += 1;
    }

    /// The envelopes of `epoch` that the relay's stream holds.
    fn relay_envelopes(&self, epoch: u32) -> Vec<Envelope> {
        self.relay
            .inner
            .entries(*self.owner().as_bytes(), *self.stream.as_bytes())
            .into_iter()
            .map(|entry| entry.envelope)
            .filter(|envelope| envelope.key_epoch == epoch)
            .collect()
    }

    /// The cut of the epoch just closed, listing every envelope of it on the
    /// relay except `omit`. Returns the manifest.
    fn cut(&mut self, omit: &[WireOpId]) -> Vec<EnvelopeDigest> {
        let epoch = self.epoch - 1;
        let mut digests: Vec<EnvelopeDigest> = self
            .relay_envelopes(epoch)
            .iter()
            .filter(|envelope| !omit.contains(&envelope.op_id))
            .map(|envelope| envelope.digest(self.owner()).expect("digest"))
            .collect();
        digests.sort();
        self.relay
            .set_manifest(self.owner(), self.stream, epoch, digests.clone());
        self.append(RosterRecord::Cut {
            epoch,
            count: digests.len() as u64,
            manifest_hash: manifest_hash(self.owner(), self.stream, epoch, &digests),
        });
        digests
    }

    /// A key update from Alice's device to `to` for `epoch`, carrying
    /// `key(epoch)`, after `alter` changed its header or content before
    /// sealing.
    fn key_update_with(
        &self,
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
            content_key: ProjectKey::from_bytes(key(epoch)),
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

    fn key_update(&self, to: &Device, epoch: u32) -> KeyUpdate {
        self.key_update_with(to, epoch, |_, _| {})
    }

    /// Posts a key update into `to`'s key updates.
    fn post(&self, to: &Device, update: &KeyUpdate) {
        let token = sign_in(&self.relay, &self.alice);
        let _: KeyUpdate = call(
            &self.relay,
            Method::Post,
            &format!("/v1/accounts/{}/key-updates", to.account()),
            Some(serde_json::to_vec(update)),
            Some(&token),
        )
        .expect("posted");
    }

    /// Carol's whole removal: the new key, Bob's key update, the removal
    /// record and the cut.
    fn remove_carol(&mut self) {
        self.new_key();
        let update = self.key_update(&self.bob, self.epoch + 1);
        self.post(&self.bob, &update);
        let carol = self.carol.account();
        self.remove(carol);
        self.cut(&[]);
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

/// The key a device holds for the project at `epoch`, if any.
fn held_key(device: &mut Device, relay: &RemovalRelay, epoch: u32) -> Option<[u8; 32]> {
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
    party
        .relay
        .inner
        .entries(*party.owner().as_bytes(), *party.stream.as_bytes())
        .last()
        .expect("an entry")
        .envelope
        .key_epoch
}

fn last_op_id(party: &Party) -> WireOpId {
    party
        .relay
        .inner
        .entries(*party.owner().as_bytes(), *party.stream.as_bytes())
        .last()
        .expect("an entry")
        .envelope
        .op_id
}

fn fault_reasons(outcome: &tracker_sync::SyncOutcome) -> Vec<String> {
    outcome
        .pull
        .faults
        .iter()
        .map(|(_, error)| error.to_string())
        .collect()
}

// What devices accept: each row of the table.

#[test]
fn an_envelope_at_the_roster_epoch_applies_only_within_its_signers_membership() {
    let mut party = party();
    party.remove_carol();
    let relay = &party.relay;
    party.bob.sync(relay);
    assert_eq!(held_key(&mut party.bob, relay, 2), Some(key(2)));

    add_task(&mut party.bob.store, PROJECT, "After the removal");
    party.bob.sync(&party.relay);
    assert_eq!(last_relay_epoch(&party), 2, "sealed at the roster epoch");
    party.alice.sync(&party.relay);
    assert!(
        party
            .alice
            .titles(PROJECT)
            .contains(&"After the removal".to_owned())
    );

    // Carol, removed, still holds a certified device; with the new key and
    // a relay's help she writes at the roster epoch.
    let op = retitle(&party.alice, &party.carol, "Carol was here");
    let forged = seal(&party, &op, 2, &party.carol, key(2));
    let hostile = Injecting::new(&party.relay, party.stream, forged);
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
    add_task(&mut party.bob.store, PROJECT, "Listed");
    party.bob.sync(&party.relay);
    add_task(&mut party.bob.store, PROJECT, "Omitted");
    party.bob.sync(&party.relay);
    let omitted = last_op_id(&party);
    // Alice's device has not pulled either. Her cut leaves one out, as if
    // the relay had shown her a stream without it.
    party.new_key();
    let update = party.key_update(&party.bob, 2);
    party.post(&party.bob, &update);
    let carol = party.carol.account();
    party.remove(carol);
    party.cut(&[omitted]);

    let outcome = party.alice.sync(&party.relay);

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
    let mut party = party();
    add_task(&mut party.bob.store, PROJECT, "Before the cut");
    party.bob.sync(&party.relay);
    party.new_key();
    let carol = party.carol.account();
    party.remove(carol);
    let cursor = |device: &Device, stream: StreamId| {
        device
            .store
            .stream_cursor(stream.as_bytes())
            .expect("cursor")
            .map_or(0, |cursor| cursor.seq)
    };
    let before = cursor(&party.alice, party.stream);

    let outcome = party.alice.sync(&party.relay);

    assert!(
        matches!(
            outcome.pull.faults.as_slice(),
            [(_, SyncError::RemovalInProgress)]
        ),
        "{:?}",
        outcome.pull.faults
    );
    assert_eq!(cursor(&party.alice, party.stream), before, "it waits there");
    assert!(
        !party
            .alice
            .titles(PROJECT)
            .contains(&"Before the cut".to_owned())
    );
    let status = party.alice.store.sync_status().expect("status");
    assert!(
        status
            .last_error
            .is_some_and(|error| error.contains("removal")),
        "reported as a removal in progress"
    );

    party.cut(&[]);
    let outcome = party.alice.sync(&party.relay);

    assert!(
        outcome.pull.faults.is_empty(),
        "{:?}",
        fault_reasons(&outcome)
    );
    assert!(
        party
            .alice
            .titles(PROJECT)
            .contains(&"Before the cut".to_owned())
    );
}

#[test]
fn an_epoch_below_the_first_roster_entry_needs_no_cut() {
    // Shared at epoch 2, with history at epoch 1 from before.
    let mut party = party_with(false, 2);
    assert_eq!(party.relay_envelopes(1).len(), 2, "project and task");
    party.remove_carol();
    assert_eq!(party.epoch, 3);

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
    let late = last_op_id(&party);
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
    assert!(
        party
            .carol
            .store
            .kept_envelopes_at_epoch(stream.as_bytes(), 2)
            .expect("kept")
            .is_empty()
    );
    // Bob is removed, and the cut lacks his last envelope.
    party.new_key();
    let update = party.key_update(&party.carol, 2);
    party.post(&party.carol, &update);
    let bob = party.bob.account();
    party.remove(bob);
    party.cut(&[late]);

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
        party
            .relay
            .set_manifest(party.owner(), party.stream, 1, digests);

        let outcome = party.bob.sync(&party.relay);

        assert_eq!(
            outcome.sharing.faults,
            vec![(project(), RosterFault::Manifest { epoch: 1, error })],
            "{what}"
        );
        assert!(
            party
                .bob
                .store
                .cut_manifest(
                    tracker_core::SyncAccountId::from_bytes(*party.owner().as_bytes()),
                    party.stream.as_bytes(),
                    1
                )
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
    // Carol's removal; the epoch-2 key update for Bob is delayed.
    party.new_key();
    let carol = party.carol.account();
    party.remove(carol);
    party.cut(&[]);
    // Dave's, with nothing written at epoch 2: a cut with no envelope.
    party.new_key();
    let update = party.key_update(&party.bob, 3);
    party.post(&party.bob, &update);
    party.remove(dave.account());
    let manifest = party.cut(&[]);
    assert!(manifest.is_empty());

    let outcome = party.bob.sync(&party.relay);
    assert_eq!(
        outcome.sharing.key_updates_applied, 0,
        "epoch 3 waits for 2"
    );
    assert!(outcome.sharing.key_update_faults.is_empty());
    assert_eq!(outcome.sharing.waiting_for_keys, vec![project()]);
    assert_eq!(party.relay.key_updates().len(), 1, "it stays");

    let update = party.key_update(&party.bob, 2);
    party.post(&party.bob, &update);
    let outcome = party.bob.sync(&party.relay);

    assert_eq!(outcome.sharing.key_updates_applied, 2);
    assert!(outcome.sharing.waiting_for_keys.is_empty());
    assert!(party.relay.key_updates().is_empty(), "deleted");
    assert_eq!(held_key(&mut party.bob, &party.relay, 3), Some(key(3)));
    assert!(
        outcome.pull.faults.is_empty(),
        "{:?}",
        fault_reasons(&outcome)
    );
    add_task(&mut party.bob.store, PROJECT, "At epoch 3");
    party.bob.sync(&party.relay);
    assert_eq!(last_relay_epoch(&party), 3);
}

// Key updates: the recipient's checks.

#[test]
fn a_key_update_is_applied_as_a_type_05_record_and_deleted() {
    let mut party = party();
    party.remove_carol();

    let outcome = party.bob.sync(&party.relay);

    assert_eq!(outcome.sharing.key_updates_applied, 1);
    assert_eq!(count_type(&party.bob, 5), 1);
    assert!(party.relay.key_updates().is_empty());
    // Another device of Bob's reads it from the keyring.
    let mut laptop = second_device(&party.relay, 2);
    assert_eq!(held_key(&mut laptop, &party.relay, 2), Some(key(2)));
}

#[test]
fn a_key_update_waits_for_its_removal_record() {
    let mut party = party();
    party.new_key();
    let update = party.key_update(&party.bob, 2);
    party.post(&party.bob, &update);

    let outcome = party.bob.sync(&party.relay);
    assert_eq!(outcome.sharing.key_updates_applied, 0);
    assert!(outcome.sharing.key_update_faults.is_empty(), "not reported");
    assert_eq!(party.relay.key_updates().len(), 1);

    let carol = party.carol.account();
    party.remove(carol);
    party.cut(&[]);
    let outcome = party.bob.sync(&party.relay);
    assert_eq!(outcome.sharing.key_updates_applied, 1);
}

/// A field, how it is altered, and the fault reported, if any.
type Alteration = (
    &'static str,
    Box<dyn Fn(&mut KeyUpdate)>,
    Option<&'static str>,
);

#[test]
fn an_altered_key_update_is_refused_or_waits() {
    let mut party = party();
    party.remove_carol();
    // Each altered copy of a real update is posted alone, and cleared after.
    let real = party.key_update(&party.bob, 2);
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
        party.post(&party.bob, &update);

        let outcome = party.bob.sync(&party.relay);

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
            party
                .relay
                .key_updates()
                .iter()
                .any(|held| held.id == update.id),
            "{field}: it stays"
        );
        assert_eq!(held_key(&mut party.bob, &party.relay, 2), None, "{field}");
        // Clear it for the next case.
        let token = sign_in(&party.relay, &party.bob);
        let _: serde_json::Value = call(
            &party.relay,
            Method::Delete,
            &format!("/v1/key-updates/{}", update.id),
            None,
            Some(&token),
        )
        .expect("deleted");
    }
}

#[test]
fn a_key_update_to_another_recipient_or_from_a_device_the_owner_did_not_certify_is_refused() {
    let mut party = party();
    party.new_key();
    let carol = party.carol.account();
    party.remove(carol);
    party.cut(&[]);
    // Sealed to Bob's key, but addressed to Carol.
    let carol_account = *party.carol.account().as_bytes();
    let wrong_recipient = party.key_update_with(&party.bob, 2, |header, _| {
        header.recipient_account = carol_account;
    });
    // Signed by Bob's own device in Alice's name.
    let bob_device = *device_id(&party.bob).as_bytes();
    let mut uncertified = party.key_update_with(&party.bob, 2, |header, _| {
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
        party.post(&party.bob, &update);
        let outcome = party.bob.sync(&party.relay);
        let faults: Vec<String> = outcome
            .sharing
            .key_update_faults
            .iter()
            .map(|(_, fault)| fault.to_string())
            .collect();
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert!(faults[0].contains(reason), "{faults:?}");
        assert_eq!(held_key(&mut party.bob, &party.relay, 2), None);
        let token = sign_in(&party.relay, &party.bob);
        let _: serde_json::Value = call(
            &party.relay,
            Method::Delete,
            &format!("/v1/key-updates/{}", update.id),
            None,
            Some(&token),
        )
        .expect("deleted");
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
    party.post(
        &party.bob,
        &wire(&sealed, sealed.sign(&keys(&party.carol).device)),
    );

    let outcome = party.bob.sync(&party.relay);

    assert!(outcome.sharing.key_update_faults.is_empty());
    assert_eq!(held_key(&mut party.bob, &party.relay, 3), None);
}

#[test]
fn a_key_update_for_a_held_epoch_is_deleted_if_the_same_and_reported_if_not() {
    let mut party = party();
    party.remove_carol();
    party.bob.sync(&party.relay);

    let same = party.key_update(&party.bob, 2);
    party.post(&party.bob, &same);
    let outcome = party.bob.sync(&party.relay);
    assert!(outcome.sharing.key_update_faults.is_empty());
    assert!(
        party.relay.key_updates().is_empty(),
        "the same key: deleted"
    );

    let other = party.key_update_with(&party.bob, 2, |_, content| {
        content.content_key = ProjectKey::from_bytes([9; 32]);
    });
    party.post(&party.bob, &other);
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
    assert_eq!(held_key(&mut party.bob, &party.relay, 2), Some(key(2)));
}

#[test]
fn two_devices_of_a_member_applying_one_key_update_at_once_write_one_record() {
    let mut party = party();
    let mut laptop = second_device(&party.relay, 2);
    party.remove_carol();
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
    assert_eq!(held_key(&mut laptop, relay.as_ref(), 2), Some(key(2)));
    assert!(relay.key_updates().is_empty());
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
    party.new_key();
    for to in [&party.bob, &eve] {
        let update = party.key_update(to, 2);
        party.post(to, &update);
    }
    let carol = party.carol.account();
    party.remove(carol);
    party.cut(&[]);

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
    assert_eq!(held_key(&mut eve, &party.relay, 2), Some(key(2)));
    assert!(eve.titles(PROJECT).contains(&"Write the script".to_owned()));
    add_task(&mut eve.store, PROJECT, "From Eve");
    eve.sync(&party.relay);
    assert_eq!(last_relay_epoch(&party), 2);
    party.bob.sync(&party.relay);
    assert!(party.bob.titles(PROJECT).contains(&"From Eve".to_owned()));
}

#[test]
fn a_removed_member_invited_again_appends_the_epochs_it_lacks_and_syncs_again() {
    let mut party = party();
    party.remove_carol();
    party.bob.sync(&party.relay);
    add_task(&mut party.bob.store, PROJECT, "While Carol was away");
    party.bob.sync(&party.relay);
    let carol_record = member(&party.carol, 2);
    party.append(carol_record);
    // The owner's side of inviting a removed member again is not built:
    // seal the invitation by hand, with every epoch to the roster epoch.
    let first = held_key(&mut party.alice, &party.relay, 1).expect("epoch 1");
    let public = party.carol.seed().public_key();
    let header = InvitationHeader {
        sender_account: *party.owner().as_bytes(),
        recipient_account: *party.carol.account().as_bytes(),
        project_stream: *party.stream.as_bytes(),
        invite_id: random_bytes(),
        alg: public.alg().tag(),
        device: *device_id(&party.alice).as_bytes(),
    };
    let sealed = InvitationContent {
        project_id: PROJECT,
        op_id_key: keys(&party.alice)
            .op_id_key
            .for_stream(party.stream.as_bytes()),
        keys: EpochKeys::new(vec![
            ProjectKey::from_bytes(first),
            ProjectKey::from_bytes(key(2)),
        ])
        .expect("keys"),
        project_name: PROJECT_NAME.to_owned(),
        owner_name: "Ray".to_owned(),
    }
    .seal(&header, &public, &mut random())
    .expect("seal");
    let invitation = Invitation {
        v: VERSION,
        id: InvitationId::from_bytes(header.invite_id),
        from: party.owner(),
        to: party.carol.account(),
        stream: party.stream,
        alg: KemAlg::new(header.alg).expect("alg"),
        device: device_id(&party.alice),
        kem_ct: KemCiphertext::try_from(sealed.kem_ct().to_vec()).expect("kem_ct"),
        ciphertext: Ciphertext::try_from(sealed.ciphertext().to_vec()).expect("ciphertext"),
        sig: InvitationSignature::from_bytes(sealed.sign(&keys(&party.alice).device)),
    };
    let token = sign_in(&party.relay, &party.alice);
    let _: Invitation = call(
        &party.relay,
        Method::Post,
        &format!("/v1/accounts/{}/mailbox", party.carol.account()),
        Some(serde_json::to_vec(&invitation)),
        Some(&token),
    )
    .expect("posted");
    assert_eq!(count_type(&party.carol, 4), 1);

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

#[test]
fn an_invitation_after_the_owners_key_moved_ahead_names_the_roster_epoch() {
    let relay = RemovalRelay::new(sharing_relay());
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
    let carol = invitee(&relay, 3);

    alice.invite(&relay, &carol.code()).expect("invite Carol");

    let roster = relay_roster(&relay, &mut alice);
    assert!(matches!(
        records(&roster).last(),
        Some(RosterRecord::Member { epoch: 1, .. })
    ));
    add_task(&mut alice.store, PROJECT, "Still at epoch 1");
    alice.sync(&relay);
    let entries = relay
        .inner
        .entries(*alice.account().as_bytes(), *stream.as_bytes());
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
fn a_removed_device_stops_syncing_the_project_and_keeps_its_data() {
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
    let removed = party.carol.store.removed_projects().expect("removed");
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].project, project());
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
}

// A hostile client's envelope, and a relay view that serves it.

/// A `task.set` by `by`'s person that retitles the project's first task as
/// `on` sees it.
fn retitle(on: &Device, by: &Device, title: &str) -> Op {
    let view = on.store.load_summary().expect("view");
    let task = *view
        .tasks
        .iter()
        .find(|(_, task)| *task.project.as_bytes() == PROJECT)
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
    inner: &'a RemovalRelay,
    stream: StreamId,
    extra: Envelope,
}

impl<'a> Injecting<'a> {
    fn new(inner: &'a RemovalRelay, stream: StreamId, extra: Envelope) -> Self {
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
