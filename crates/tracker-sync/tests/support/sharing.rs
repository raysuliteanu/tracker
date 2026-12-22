//! Accounts, devices and relay helpers for the sharing tests.

#![allow(clippy::expect_used, dead_code)]

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use tracker_core::{AccountId, OpKind, ProjectId};
use tracker_crypto::{
    InvitationContent, KemSeed, KeyEpoch, KeyringRecord, SealedInvitation, SharingRecord,
};
use tracker_proto::{
    Action, AuthProof, ChallengeRequest, ChallengeResponse, DeviceId, DeviceKey, Envelope,
    EnvelopeHeader, EnvelopeSignature, Invitation, Mailbox, Proof, Pull, Push, PushResult,
    RosterPull, RosterRecord, Sequence, Session, SessionRequest, SessionToken, StreamId,
    SyncAccountId, WireOpId, from_json,
};
use tracker_store::Store;
use tracker_sync::{
    AcceptError, Accepted, Enroll, IncomingState, InvitationOutcome, InvitationRef, Method,
    ReceivedInvitation, Request, Response, SecretStore, SenderCheck, ShareCode, SharingError,
    SyncEngine, SyncOutcome, Transport, TransportError, create_account, join_account, sync_once,
};

use super::{BACKEND, InProcess, add_project, origin, phrase, random, secrets, store};

pub const INBOX: [u8; 16] = [1; 16];
pub const PROJECT: [u8; 16] = [2; 16];
pub const PROJECT_NAME: &str = "YouTube channel";

pub fn now() -> u64 {
    u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("time")
            .as_millis(),
    )
    .expect("ms")
}

pub fn project() -> ProjectId {
    ProjectId::from_bytes(PROJECT)
}

/// An enrolled device.
pub struct Device {
    pub home: tempfile::TempDir,
    pub store: Store,
}

impl Device {
    /// The invitations this device has seen and not answered.
    pub fn seen_invitations(
        &mut self,
        relay: &(impl Transport + ?Sized),
    ) -> Vec<ReceivedInvitation> {
        self.engine(relay)
            .incoming_invitations()
            .expect("invitations")
            .into_iter()
            .filter(|invitation| invitation.state == IncomingState::Seen)
            .collect()
    }

    /// The only invitation this device has seen and not answered.
    pub fn invitation(&mut self, relay: &(impl Transport + ?Sized)) -> InvitationRef {
        let seen = self.seen_invitations(relay);
        assert_eq!(seen.len(), 1, "one invitation: {seen:?}");
        seen[0].id
    }

    /// Accepts `id` as Dana.
    pub fn accept(
        &mut self,
        relay: &(impl Transport + ?Sized),
        id: &InvitationRef,
        check: SenderCheck<'_>,
    ) -> Result<Accepted, AcceptError> {
        self.engine(relay)
            .accept(id, check, Some("Dana"), &mut random(), now())
    }

    /// Syncs, then accepts the only invitation with the sender's code.
    pub fn accept_from(
        &mut self,
        relay: &(impl Transport + ?Sized),
        sender: &ShareCode,
    ) -> Result<Accepted, AcceptError> {
        self.sync(relay);
        let id = self.invitation(relay);
        self.accept(relay, &id, SenderCheck::ShareCode(sender))
    }

    /// The titles of the tasks of a project, sorted.
    pub fn titles(&self, project: [u8; 16]) -> Vec<String> {
        let view = self.store.load_summary().expect("view");
        let mut titles: Vec<String> = view
            .tasks
            .values()
            .filter(|task| *task.project.as_bytes() == project)
            .map(|task| task.title.clone())
            .collect();
        titles.sort();
        titles
    }

    pub fn engine<'a, T: Transport + ?Sized>(&'a mut self, relay: &'a T) -> SyncEngine<'a, T> {
        SyncEngine::open(&mut self.store, relay, &secrets(self.home.path())).expect("engine")
    }

    pub fn invite(
        &mut self,
        relay: &(impl Transport + ?Sized),
        code: &ShareCode,
    ) -> Result<InvitationOutcome, SharingError> {
        self.invite_named(relay, code, Some("Ray"))
    }

    pub fn invite_named(
        &mut self,
        relay: &(impl Transport + ?Sized),
        code: &ShareCode,
        name: Option<&str>,
    ) -> Result<InvitationOutcome, SharingError> {
        self.engine(relay)
            .invite(project(), code, name, &mut random(), now())
    }

    pub fn sync(&mut self, relay: &(impl Transport + ?Sized)) -> SyncOutcome {
        sync_once(
            &mut self.store,
            relay,
            &secrets(self.home.path()),
            &mut random(),
            now(),
            None,
        )
        .expect("sync")
    }

    pub fn account(&self) -> SyncAccountId {
        SyncAccountId::from_bytes(
            self.store
                .enrollment()
                .expect("read")
                .expect("enrolled")
                .account_id,
        )
    }

    pub fn code(&self) -> ShareCode {
        ShareCode::from(self.account())
    }

    pub fn person(&self) -> AccountId {
        self.store
            .local_identity()
            .expect("read")
            .expect("identity")
            .0
    }

    pub fn device_key(&self) -> [u8; 32] {
        self.store
            .enrollment()
            .expect("read")
            .expect("enrolled")
            .device_key
    }

    pub fn stream(&mut self, relay: &(impl Transport + ?Sized)) -> StreamId {
        let engine = self.engine(relay);
        let (stream, _) = engine
            .project_key(&PROJECT, KeyEpoch::FIRST)
            .expect("mapped");
        StreamId::from_bytes(stream)
    }

    pub fn count_ops(&self, kind: OpKind) -> usize {
        self.store
            .all_ops()
            .expect("ops")
            .iter()
            .filter(|op| op.kind == kind)
            .count()
    }

    /// The record types of the confirmed keyring, in order.
    pub fn keyring_types(&self) -> Vec<u8> {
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
    pub fn seed(&self) -> KemSeed {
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

pub fn enroll<'a>(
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
pub fn account(relay: &impl Transport, seed: u8) -> Device {
    account_as(relay, seed, None, true)
}

/// As `account`, without `PROJECT`: someone to invite to it.
pub fn invitee(relay: &impl Transport, seed: u8) -> Device {
    account_as(relay, seed, None, false)
}

/// As `account`, with the local person ID `person` before enrolling, so
/// that the account's person ID is that one, and `PROJECT` if `owner`.
pub fn account_as(
    relay: &impl Transport,
    seed: u8,
    person: Option<AccountId>,
    owner: bool,
) -> Device {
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
pub fn second_device(relay: &impl Transport, seed: u8) -> Device {
    let home = tempfile::tempdir().expect("home");
    let mut store = store(home.path());
    let phrase = phrase(seed);
    let file = secrets(home.path());
    join_account(&mut store, relay, &mut random(), enroll(&phrase, &file)).expect("join");
    let mut device = Device { home, store };
    device.sync(relay);
    device
}

pub fn sharing_relay() -> InProcess {
    InProcess::new().with_sharing()
}

/// Signs in as a device directly, to read what the relay holds.
pub fn sign_in(relay: &(impl Transport + ?Sized), device: &Device) -> SessionToken {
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

pub fn call<R: serde::de::DeserializeOwned>(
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
pub fn relay_roster(relay: &(impl Transport + ?Sized), owner: &mut Device) -> RosterPull {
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

pub fn mailbox(relay: &(impl Transport + ?Sized), device: &Device) -> Vec<Invitation> {
    let token = sign_in(relay, device);
    let mailbox: Mailbox =
        call(relay, Method::Get, "/v1/mailbox", None, Some(&token)).expect("mailbox");
    mailbox.invitations
}

/// Verifies and opens an invitation as its recipient would, against the
/// sender's device key.
pub fn open(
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
pub fn append_keyring_record(relay: &(impl Transport + ?Sized), device: &Device, plaintext: &[u8]) {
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
pub struct FailOnce<T> {
    pub inner: T,
    pub method: Method,
    pub path: String,
    pub skip: AtomicUsize,
    pub after_sending: bool,
    pub failed: AtomicBool,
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

pub fn fail_once(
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
pub struct RosterRewrite<T> {
    pub inner: T,
    pub rewrite: Box<dyn Fn(&mut Response)>,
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

pub fn rewriting(
    relay: &InProcess,
    rewrite: impl Fn(&mut Response) + 'static,
) -> RosterRewrite<InProcess> {
    RosterRewrite {
        inner: relay.clone(),
        rewrite: Box::new(rewrite),
    }
}

/// Runs `hook` once, just before the first roster entry is posted.
pub struct BeforeRosterPost<T> {
    pub inner: Arc<T>,
    pub hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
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

pub fn records(pull: &RosterPull) -> Vec<RosterRecord> {
    pull.entries
        .iter()
        .map(|entry| entry.record().expect("record"))
        .collect()
}

pub fn member(device: &Device, epoch: u32) -> RosterRecord {
    let enrollment = device.store.enrollment().expect("read").expect("enrolled");
    RosterRecord::Member {
        account_id: device.account(),
        account_key: tracker_proto::AccountKey::from_bytes(enrollment.account_key),
        person_id: tracker_proto::PersonId::from_bytes(*device.person().as_bytes()),
        epoch,
    }
}
