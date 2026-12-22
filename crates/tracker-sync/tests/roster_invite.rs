//! Rosters and the invite flow (docs/sync-encryption.md, "Roster",
//! "Invitation" and "Keyring record types for sharing"; sharing design §6.4,
//! §6.5 and §6.7), against the relay in process with several accounts.

#![cfg(feature = "sharing")]
#![allow(clippy::expect_used)]

mod support;

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use support::{BACKEND, Counting, InProcess, add_project, origin, phrase, random, secrets, store};
use tracker_core::{AccountId, OpKind, ProjectId};
use tracker_crypto::{
    InvitationContent, KemAlgorithm, KemSeed, KeyEpoch, KeyringRecord, ProjectKey,
    SealedInvitation, SharingRecord,
};
use tracker_proto::{
    Action, AuthProof, ChallengeRequest, ChallengeResponse, DeviceId, DeviceKey, Envelope,
    EnvelopeHeader, EnvelopeSignature, Invitation, Mailbox, Proof, Pull, Push, PushResult,
    RosterEntry, RosterPull, RosterRecord, RosterRecordBytes, RosterSignature, Sequence, Session,
    SessionRequest, SessionToken, StreamId, SyncAccountId, WireOpId, from_json,
};
use tracker_store::{InvitationStep, SharedRole, Store};
use tracker_sync::{
    Enroll, InvalidRosterEntry, InvitationOutcome, Method, Request, Response, RosterFault,
    SecretStore, ShareCode, SharingError, SyncEngine, SyncError, SyncOutcome, Transport,
    TransportError, create_account, join_account, sync_once,
};

const INBOX: [u8; 16] = [1; 16];
const PROJECT: [u8; 16] = [2; 16];
const PROJECT_NAME: &str = "YouTube channel";

fn now() -> u64 {
    u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("time")
            .as_millis(),
    )
    .expect("ms")
}

fn project() -> ProjectId {
    ProjectId::from_bytes(PROJECT)
}

/// An enrolled device.
struct Device {
    home: tempfile::TempDir,
    store: Store,
}

impl Device {
    fn engine<'a, T: Transport + ?Sized>(&'a mut self, relay: &'a T) -> SyncEngine<'a, T> {
        SyncEngine::open(&mut self.store, relay, &secrets(self.home.path())).expect("engine")
    }

    fn invite(
        &mut self,
        relay: &(impl Transport + ?Sized),
        code: &ShareCode,
    ) -> Result<InvitationOutcome, SharingError> {
        self.invite_named(relay, code, Some("Ray"))
    }

    fn invite_named(
        &mut self,
        relay: &(impl Transport + ?Sized),
        code: &ShareCode,
        name: Option<&str>,
    ) -> Result<InvitationOutcome, SharingError> {
        self.engine(relay)
            .invite(project(), code, name, &mut random(), now())
    }

    fn sync(&mut self, relay: &(impl Transport + ?Sized)) -> SyncOutcome {
        sync_once(
            &mut self.store,
            relay,
            &secrets(self.home.path()),
            &mut random(),
            now(),
        )
        .expect("sync")
    }

    fn account(&self) -> SyncAccountId {
        SyncAccountId::from_bytes(
            self.store
                .enrollment()
                .expect("read")
                .expect("enrolled")
                .account_id,
        )
    }

    fn code(&self) -> ShareCode {
        ShareCode::from(self.account())
    }

    fn person(&self) -> AccountId {
        self.store
            .local_identity()
            .expect("read")
            .expect("identity")
            .0
    }

    fn device_key(&self) -> [u8; 32] {
        self.store
            .enrollment()
            .expect("read")
            .expect("enrolled")
            .device_key
    }

    fn stream(&mut self, relay: &(impl Transport + ?Sized)) -> StreamId {
        let engine = self.engine(relay);
        let (stream, _) = engine
            .project_key(&PROJECT, KeyEpoch::FIRST)
            .expect("mapped");
        StreamId::from_bytes(stream)
    }

    fn count_ops(&self, kind: OpKind) -> usize {
        self.store
            .all_ops()
            .expect("ops")
            .iter()
            .filter(|op| op.kind == kind)
            .count()
    }

    /// The record types of the confirmed keyring, in order.
    fn keyring_types(&self) -> Vec<u8> {
        let keys = secrets(self.home.path())
            .load()
            .expect("load")
            .expect("secrets");
        let mut entries = self.store.keyring_entries().expect("entries");
        entries.sort_by_key(|entry| entry.seq);
        entries
            .iter()
            .filter(|entry| entry.seq.is_some())
            .map(|entry| {
                let envelope: Envelope = from_json(entry.envelope.as_bytes()).expect("envelope");
                let header = envelope.header(self.account()).expect("header");
                KeyringRecord::open(
                    &keys.keyring_key,
                    &header.aad(),
                    envelope.ciphertext.as_bytes(),
                )
                .expect("record")
                .encode()[0]
            })
            .collect()
    }

    /// This account's encryption key seed, from its keyring.
    fn seed(&self) -> KemSeed {
        let keys = secrets(self.home.path())
            .load()
            .expect("load")
            .expect("secrets");
        self.store
            .keyring_entries()
            .expect("entries")
            .iter()
            .find_map(|entry| {
                let envelope: Envelope = from_json(entry.envelope.as_bytes()).expect("envelope");
                let header = envelope.header(self.account()).expect("header");
                let record = KeyringRecord::open(
                    &keys.keyring_key,
                    &header.aad(),
                    envelope.ciphertext.as_bytes(),
                )
                .expect("record");
                let KeyringRecord::Unknown { record_type, body } = record else {
                    return None;
                };
                match SharingRecord::decode(record_type, &body) {
                    Ok(Some(SharingRecord::EncryptionSeed(seed))) => Some(seed),
                    _ => None,
                }
            })
            .expect("a seed")
    }
}

fn enroll<'a>(
    phrase: &'a tracker_crypto::RecoveryPhrase,
    file: &'a tracker_sync::FileSecretStore,
) -> Enroll<'a> {
    Enroll {
        relay: origin(),
        phrase,
        invite_code: None,
        secrets: file,
        backend: BACKEND,
    }
}

/// The first device of a new account, holding its Inbox and `PROJECT`, with
/// its keyring synced and its key bundle published if the relay shares.
fn account(relay: &impl Transport, seed: u8) -> Device {
    account_as(relay, seed, None, true)
}

/// As `account`, without `PROJECT`: someone to invite to it.
fn invitee(relay: &impl Transport, seed: u8) -> Device {
    account_as(relay, seed, None, false)
}

/// As `account`, with the local person ID `person` before enrolling, so
/// that the account's person ID is that one, and `PROJECT` if `owner`.
fn account_as(relay: &impl Transport, seed: u8, person: Option<AccountId>, owner: bool) -> Device {
    let home = tempfile::tempdir().expect("home");
    let mut store = store(home.path());
    if let Some(person) = person {
        let write = store.begin_write().expect("write");
        write
            .ensure_identity(person, tracker_core::DeviceId::from_bytes([seed; 16]))
            .expect("identity");
        write.commit().expect("commit");
    }
    add_project(&mut store, INBOX, "Inbox");
    if owner {
        add_project(&mut store, PROJECT, PROJECT_NAME);
    }
    let phrase = phrase(seed);
    let file = secrets(home.path());
    create_account(&mut store, relay, &mut random(), enroll(&phrase, &file)).expect("create");
    let mut device = Device { home, store };
    device.sync(relay);
    let mut engine = device.engine(relay);
    match engine.publish_key_bundle(&mut random()) {
        Ok(_) | Err(SharingError::RelayWithoutSharing) => {}
        Err(error) => panic!("publish: {error}"),
    }
    drop(engine);
    device
}

/// Another device of the account of `seed`, synced once.
fn second_device(relay: &impl Transport, seed: u8) -> Device {
    let home = tempfile::tempdir().expect("home");
    let mut store = store(home.path());
    let phrase = phrase(seed);
    let file = secrets(home.path());
    join_account(&mut store, relay, &mut random(), enroll(&phrase, &file)).expect("join");
    let mut device = Device { home, store };
    device.sync(relay);
    device
}

fn sharing_relay() -> InProcess {
    InProcess::new().with_sharing()
}

/// Signs in as a device directly, to read what the relay holds.
fn sign_in(relay: &(impl Transport + ?Sized), device: &Device) -> SessionToken {
    let enrollment = device.store.enrollment().expect("read").expect("enrolled");
    let (_, device_id) = device
        .store
        .local_identity()
        .expect("read")
        .expect("identity");
    let keys = secrets(device.home.path())
        .load()
        .expect("load")
        .expect("secrets");
    let account_id = SyncAccountId::from_bytes(enrollment.account_id);
    let device_id = DeviceId::from_bytes(*device_id.as_bytes());
    let device_key = DeviceKey::from_bytes(enrollment.device_key);
    let challenge: ChallengeResponse = call(
        relay,
        Method::Post,
        "/v1/challenges",
        Some(serde_json::to_vec(&ChallengeRequest {
            action: Action::Session,
            account_id,
            device_id,
            device_key,
        })),
        None,
    )
    .expect("challenge");
    let proof = Proof::from_bytes(
        keys.device.sign(
            &AuthProof {
                action: Action::Session,
                origin: &origin(),
                account: account_id,
                device: device_id,
                device_key,
                challenge: challenge.challenge,
            }
            .frame(),
        ),
    );
    let session: Session = call(
        relay,
        Method::Post,
        "/v1/sessions",
        Some(serde_json::to_vec(&SessionRequest {
            challenge: challenge.challenge,
            proof,
        })),
        None,
    )
    .expect("session");
    session.token
}

fn call<R: serde::de::DeserializeOwned>(
    relay: &(impl Transport + ?Sized),
    method: Method,
    path: &str,
    body: Option<serde_json::Result<Vec<u8>>>,
    token: Option<&SessionToken>,
) -> Result<R, u16> {
    let response = relay
        .send(Request {
            method,
            path: path.to_owned(),
            body: body.map(|body| body.expect("JSON")),
            token,
        })
        .expect("send");
    if response.status == 200 {
        Ok(from_json(&response.body).expect("response"))
    } else {
        Err(response.status)
    }
}

/// The roster the relay holds for the owner's project, read by the owner.
fn relay_roster(relay: &(impl Transport + ?Sized), owner: &mut Device) -> RosterPull {
    let token = sign_in(relay, owner);
    let stream = owner.stream(relay);
    call(
        relay,
        Method::Get,
        &format!(
            "/v1/accounts/{}/streams/{stream}/roster?after=0&limit=256",
            owner.account()
        ),
        None,
        Some(&token),
    )
    .expect("roster")
}

fn mailbox(relay: &(impl Transport + ?Sized), device: &Device) -> Vec<Invitation> {
    let token = sign_in(relay, device);
    let mailbox: Mailbox =
        call(relay, Method::Get, "/v1/mailbox", None, Some(&token)).expect("mailbox");
    mailbox.invitations
}

/// Verifies and opens an invitation as its recipient would, against the
/// sender's device key.
fn open(
    invitation: &Invitation,
    recipient: &Device,
    sender_device_key: [u8; 32],
    epoch: u32,
) -> InvitationContent {
    let header = tracker_crypto::InvitationHeader {
        sender_account: *invitation.from.as_bytes(),
        recipient_account: *invitation.to.as_bytes(),
        project_stream: *invitation.stream.as_bytes(),
        invite_id: *invitation.id.as_bytes(),
        alg: invitation.alg.get(),
        device: *invitation.device.as_bytes(),
    };
    let sealed = SealedInvitation::new(
        header,
        invitation.kem_ct.as_bytes().to_vec(),
        invitation.ciphertext.as_bytes().to_vec(),
    )
    .expect("lengths");
    sealed
        .verify_signature(&sender_device_key, invitation.sig.as_bytes())
        .expect("signed by the sender's device");
    sealed
        .open(&recipient.seed(), KeyEpoch::new(epoch).expect("epoch"))
        .expect("opens with the recipient's seed")
}

/// Appends a keyring record with this plaintext at the relay's head, as a
/// device of the account could.
fn append_keyring_record(relay: &(impl Transport + ?Sized), device: &Device, plaintext: &[u8]) {
    let token = sign_in(relay, device);
    let enrollment = device.store.enrollment().expect("read").expect("enrolled");
    let (_, device_id) = device
        .store
        .local_identity()
        .expect("read")
        .expect("identity");
    let keys = secrets(device.home.path())
        .load()
        .expect("load")
        .expect("secrets");
    let stream = StreamId::from_bytes(enrollment.keyring_stream);
    let pull: Pull = call(
        relay,
        Method::Get,
        &format!("/v1/streams/{stream}?after=0&limit=256"),
        None,
        Some(&token),
    )
    .expect("pull");
    let mut record_id = [0; 32];
    getrandom::fill(&mut record_id).expect("random");
    let header = EnvelopeHeader {
        account: SyncAccountId::from_bytes(enrollment.account_id),
        stream,
        op_id: WireOpId::from_bytes(record_id),
        key_epoch: 0,
        device: DeviceId::from_bytes(*device_id.as_bytes()),
    };
    let sealed = KeyringRecord::decode(plaintext)
        .expect("record")
        .seal(&keys.keyring_key, &header.aad(), &mut random())
        .expect("seal");
    let ciphertext = sealed.try_into().expect("ciphertext");
    let sig = EnvelopeSignature::from_bytes(keys.device.sign(&header.signature_frame(&ciphertext)));
    let push = Push {
        envelopes: vec![Envelope {
            v: tracker_proto::VERSION,
            stream,
            op_id: header.op_id,
            key_epoch: 0,
            device: header.device,
            ciphertext,
            sig,
        }],
        if_head: Sequence::new(pull.head.get()),
    };
    let _: PushResult = call(
        relay,
        Method::Post,
        &format!("/v1/streams/{stream}/ops"),
        Some(serde_json::to_vec(&push)),
        Some(&token),
    )
    .expect("append");
}

/// Fails one request of `method` whose path contains `path`, after letting
/// `skip` of them through, as if the connection dropped before the relay got
/// it or, with `after_sending`, after the relay committed it.
struct FailOnce<T> {
    inner: T,
    method: Method,
    path: String,
    skip: AtomicUsize,
    after_sending: bool,
    failed: AtomicBool,
}

impl<T: Transport> Transport for FailOnce<T> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        if request.method == self.method
            && request.path.contains(&self.path)
            && !self.failed.load(Ordering::SeqCst)
        {
            if self.skip.load(Ordering::SeqCst) > 0 {
                self.skip.fetch_sub(1, Ordering::SeqCst);
            } else {
                self.failed.store(true, Ordering::SeqCst);
                if self.after_sending {
                    let _ = self.inner.send(request);
                }
                return Err(TransportError::Offline("connection dropped".to_owned()));
            }
        }
        self.inner.send(request)
    }
}

fn fail_once(
    relay: &InProcess,
    method: Method,
    path: impl Into<String>,
    skip: usize,
    after_sending: bool,
) -> FailOnce<InProcess> {
    FailOnce {
        inner: relay.clone(),
        method,
        path: path.into(),
        skip: AtomicUsize::new(skip),
        after_sending,
        failed: AtomicBool::new(false),
    }
}

/// Rewrites the relay's answer to each roster pull.
struct RosterRewrite<T> {
    inner: T,
    rewrite: Box<dyn Fn(&mut Response)>,
}

impl<T: Transport> Transport for RosterRewrite<T> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        let pull = request.method == Method::Get && request.path.contains("/roster?");
        let mut response = self.inner.send(request)?;
        if pull {
            (self.rewrite)(&mut response);
        }
        Ok(response)
    }
}

fn rewriting(
    relay: &InProcess,
    rewrite: impl Fn(&mut Response) + 'static,
) -> RosterRewrite<InProcess> {
    RosterRewrite {
        inner: relay.clone(),
        rewrite: Box::new(rewrite),
    }
}

/// Runs `hook` once, just before the first roster entry is posted.
struct BeforeRosterPost<T> {
    inner: Arc<T>,
    hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl<T: Transport> Transport for BeforeRosterPost<T> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        if request.method == Method::Post && request.path.ends_with("/roster") {
            let hook = self.hook.lock().expect("hook").take();
            if let Some(hook) = hook {
                hook();
            }
        }
        self.inner.as_ref().send(request)
    }
}

fn records(pull: &RosterPull) -> Vec<RosterRecord> {
    pull.entries
        .iter()
        .map(|entry| entry.record().expect("record"))
        .collect()
}

fn member(device: &Device, epoch: u32) -> RosterRecord {
    let enrollment = device.store.enrollment().expect("read").expect("enrolled");
    RosterRecord::Member {
        account_id: device.account(),
        account_key: tracker_proto::AccountKey::from_bytes(enrollment.account_key),
        person_id: tracker_proto::PersonId::from_bytes(*device.person().as_bytes()),
        epoch,
    }
}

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

/// Alice invites Bob, and Bob's keyring gets the type `04` record that
/// accepting writes. Returns Bob and the record's plaintext.
fn joined(relay: &InProcess, alice: &mut Device, bob: Device) -> (Device, Vec<u8>) {
    joined_with_key(relay, alice, bob, None)
}

fn joined_with_key(
    relay: &InProcess,
    alice: &mut Device,
    mut bob: Device,
    owner_key: Option<[u8; 32]>,
) -> (Device, Vec<u8>) {
    alice.invite(relay, &bob.code()).expect("invite");
    let invitation = mailbox(relay, &bob).remove(0);
    let content = open(&invitation, &bob, alice.device_key(), 1);
    let enrollment = alice.store.enrollment().expect("read").expect("enrolled");
    let record = SharingRecord::SharedProject {
        project_id: content.project_id,
        project_stream: *invitation.stream.as_bytes(),
        owner_account: *alice.account().as_bytes(),
        owner_account_key: owner_key.unwrap_or(enrollment.account_key),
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

    let (mut bob, _) = joined_with_key(&relay, &mut alice, bob, Some([9; 32]));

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
        record: RosterRecordBytes::try_from(vec![9, 1, 2, 3]).expect("record"),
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

    assert_eq!(
        outcome.sharing.faults,
        vec![(project(), RosterFault::UpgradeNeeded { index: 3 })]
    );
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
