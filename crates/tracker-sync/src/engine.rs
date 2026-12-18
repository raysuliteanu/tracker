use std::{cell::RefCell, collections::HashMap};

use tracker_core::default_project;
use tracker_crypto::{
    KeyEpoch, KeyringRecord, ProjectKey, SecureRandom, random_bytes, verify_signature,
};
use tracker_proto::{
    Action, AuthProof, ChallengeRequest, ChallengeResponse, Ciphertext, Device, DeviceId,
    DeviceKey, DeviceList, Envelope, EnvelopeHeader, EnvelopeSignature, ErrorCode, Origin, Proof,
    Pull, Push, PushResult, Sequence, Session, SessionRequest, SessionToken, StreamId,
    SyncAccountId, WireOpId, device_certificate_frame, from_json,
};
use tracker_store::{Enrollment, EnrollmentState, KeyringEntry, Store, StreamCursor, StreamKind};

use crate::{
    DeviceSecrets, SecretStore, SyncError, Transport, keyring::KeyringState, lock::SyncLock,
    relay::Relay,
};

/// How many times one sync proposes keyring records after losing a race.
const KEYRING_ATTEMPTS: usize = 8;
const PAGE: u32 = 256;

/// Syncs one enrolled store. Only one engine runs per store at a time.
pub struct SyncEngine<'a, T: ?Sized> {
    store: &'a mut Store,
    relay: Relay<'a, T>,
    origin: Origin,
    enrollment: Enrollment,
    account_id: SyncAccountId,
    keyring_stream: StreamId,
    device_id: DeviceId,
    secrets: DeviceSecrets,
    keyring: KeyringState,
    /// Device keys whose certificates were checked against the account key.
    devices: RefCell<HashMap<DeviceId, DeviceKey>>,
    session: RefCell<Option<SessionToken>>,
    _lock: SyncLock,
}

impl<'a, T: Transport + ?Sized> SyncEngine<'a, T> {
    pub fn open(
        store: &'a mut Store,
        transport: &'a T,
        secrets: &dyn SecretStore,
    ) -> Result<Self, SyncError> {
        let lock = SyncLock::acquire(store.path())?;
        let enrollment = store
            .enrollment()?
            .filter(|enrollment| enrollment.state == EnrollmentState::Enrolled)
            .ok_or(SyncError::NotEnrolled)?;
        let secrets = secrets.load()?.ok_or(SyncError::SecretsMissing)?;
        if secrets.device.public() != enrollment.device_key {
            return Err(SyncError::SecretsMissing);
        }
        let (_, device) = store.local_identity()?.ok_or(SyncError::NotEnrolled)?;
        let origin = enrollment.relay.parse().map_err(|_| {
            SyncError::InvalidResponse("the recorded relay origin is invalid".to_owned())
        })?;
        let account_id = SyncAccountId::from_bytes(enrollment.account_id);
        let keyring_stream = StreamId::from_bytes(enrollment.keyring_stream);
        let mut keyring = KeyringState::new(enrollment.keyring_stream);
        for entry in store.keyring_entries()? {
            if entry.seq.is_some() {
                let record = open_keyring_entry(&secrets, account_id, &entry)?;
                keyring
                    .apply(record)
                    .map_err(|conflict| SyncError::Keyring(conflict.to_string()))?;
            }
        }
        let mut devices = HashMap::new();
        devices.insert(
            DeviceId::from_bytes(*device.as_bytes()),
            DeviceKey::from_bytes(enrollment.device_key),
        );
        Ok(Self {
            store,
            relay: Relay { transport },
            origin,
            account_id,
            keyring_stream,
            device_id: DeviceId::from_bytes(*device.as_bytes()),
            enrollment,
            secrets,
            keyring,
            devices: RefCell::new(devices),
            session: RefCell::new(None),
            _lock: lock,
        })
    }

    /// The account's person ID and Inbox, once the keyring confirms them.
    pub fn keyring_identity(&self) -> Option<([u8; 16], [u8; 16])> {
        self.keyring.identity()
    }

    /// A project's stream and its key at `epoch`, once confirmed.
    pub fn project_key(
        &self,
        project: &[u8; 16],
        epoch: KeyEpoch,
    ) -> Option<([u8; 32], &ProjectKey)> {
        let (stream, _, _) = self.keyring.latest(project)?;
        Some((stream, self.keyring.key(project, epoch)?))
    }

    pub fn latest_epoch(&self, project: &[u8; 16]) -> Option<KeyEpoch> {
        self.keyring.latest(project).map(|(_, epoch, _)| epoch)
    }

    /// Pulls the keyring, then proposes the identity and project keys this
    /// store needs, until the relay has confirmed them all.
    pub fn sync_keyring(&mut self, random: &mut impl SecureRandom) -> Result<(), SyncError> {
        self.pull_keyring()?;
        for _ in 0..KEYRING_ATTEMPTS {
            self.drop_settled_proposals()?;
            self.propose_missing(random)?;
            let proposals: Vec<KeyringEntry> = self
                .store
                .keyring_entries()?
                .into_iter()
                .filter(|entry| entry.seq.is_none())
                .collect();
            if proposals.is_empty() {
                return Ok(());
            }
            let mut head = self.cursor(&self.keyring_stream)?.seq;
            for proposal in &proposals {
                let envelope = parse_envelope(&proposal.envelope)?;
                let push = Push {
                    envelopes: vec![envelope],
                    if_head: Some(
                        Sequence::new(head)
                            .ok_or(SyncError::Keyring("head out of range".to_owned()))?,
                    ),
                };
                let path = format!("/v1/streams/{}/ops", self.keyring_stream);
                match self
                    .authorized(|token| self.relay.post::<_, PushResult>(&path, &push, Some(token)))
                {
                    Ok(result) => {
                        if let Some(entry) = result.entries.first() {
                            head = entry.seq.get();
                        }
                    }
                    // Another device appended first; pull and look again.
                    Err(SyncError::Rejected {
                        code: ErrorCode::HeadChanged,
                        ..
                    }) => break,
                    Err(error) => return Err(error),
                }
            }
            // A proposal counts only once a pull confirms it.
            self.pull_keyring()?;
        }
        self.drop_settled_proposals()?;
        if self
            .store
            .keyring_entries()?
            .iter()
            .any(|entry| entry.seq.is_none())
        {
            return Err(SyncError::Busy);
        }
        Ok(())
    }

    /// Proposes the identity record and a key for each local project the
    /// keyring does not map, unless a proposal is already waiting.
    fn propose_missing(&mut self, random: &mut impl SecureRandom) -> Result<(), SyncError> {
        let pending: Vec<KeyringRecord> = self
            .store
            .keyring_entries()?
            .iter()
            .filter(|entry| entry.seq.is_none())
            .map(|entry| open_keyring_entry(&self.secrets, self.account_id, entry))
            .collect::<Result<_, _>>()?;
        let view = self.store.load_summary()?;
        let mut records = Vec::new();
        let identity_pending = pending
            .iter()
            .any(|record| matches!(record, KeyringRecord::AccountIdentity { .. }));
        if self.keyring.identity().is_none() && !identity_pending {
            // A joining device has no Inbox until it adopts the account's.
            if let (Some((person, _)), Some(inbox)) =
                (self.store.local_identity()?, default_project(&view))
            {
                records.push(KeyringRecord::AccountIdentity {
                    person_id: *person.as_bytes(),
                    inbox_project_id: *inbox.as_bytes(),
                });
            }
        }
        for project in view.projects.keys() {
            let project = *project.as_bytes();
            let mapped = self.keyring.latest(&project).is_some();
            let proposed = pending.iter().any(|record| {
                matches!(record, KeyringRecord::ProjectKey { project_id, .. } if *project_id == project)
            });
            if !mapped && !proposed {
                records.push(KeyringRecord::ProjectKey {
                    project_id: project,
                    stream: random_bytes(random)?,
                    epoch: KeyEpoch::FIRST,
                    key: ProjectKey::generate(random)?,
                });
            }
        }
        for record in records {
            let record_id = WireOpId::from_bytes(random_bytes(random)?);
            let envelope = self.seal_keyring_record(&record, record_id, random)?;
            let json = serde_json::to_string(&envelope)
                .map_err(|error| SyncError::Keyring(error.to_string()))?;
            self.store
                .propose_keyring_entry(record_id.as_bytes(), &json)?;
        }
        Ok(())
    }

    /// Drops proposals that the confirmed keyring already covers, as after
    /// another device won a race for the same project or identity.
    fn drop_settled_proposals(&mut self) -> Result<(), SyncError> {
        for entry in self.store.keyring_entries()? {
            if entry.seq.is_some() {
                continue;
            }
            let settled = match open_keyring_entry(&self.secrets, self.account_id, &entry)? {
                KeyringRecord::ProjectKey { project_id, .. } => {
                    self.keyring.latest(&project_id).is_some()
                }
                KeyringRecord::AccountIdentity { .. } => self.keyring.identity().is_some(),
                KeyringRecord::Unknown { .. } => true,
            };
            if settled {
                self.store.drop_keyring_proposal(&entry.record_id)?;
            }
        }
        Ok(())
    }

    fn seal_keyring_record(
        &self,
        record: &KeyringRecord,
        record_id: WireOpId,
        random: &mut impl SecureRandom,
    ) -> Result<Envelope, SyncError> {
        let header = EnvelopeHeader {
            account: self.account_id,
            stream: self.keyring_stream,
            op_id: record_id,
            key_epoch: 0,
            device: self.device_id,
        };
        let sealed = record.seal(&self.secrets.keyring_key, &header.aad(), random)?;
        let ciphertext = Ciphertext::try_from(sealed)
            .map_err(|_| SyncError::Keyring("sealed record is too short".to_owned()))?;
        let sig = EnvelopeSignature::from_bytes(
            self.secrets
                .device
                .sign(&header.signature_frame(&ciphertext)),
        );
        Ok(Envelope {
            v: tracker_proto::VERSION,
            stream: self.keyring_stream,
            op_id: record_id,
            key_epoch: 0,
            device: self.device_id,
            ciphertext,
            sig,
        })
    }

    /// Pulls keyring records after the cursor, verifies them and stores each
    /// page with the cursor. Any invalid record stops the pull.
    fn pull_keyring(&mut self) -> Result<(), SyncError> {
        let stream = self.keyring_stream;
        loop {
            let cursor = self.cursor(&stream)?;
            let Some(pull) = self.fetch_page(&stream, &cursor)? else {
                return Ok(());
            };
            let proposals: HashMap<[u8; 32], KeyringEntry> = self
                .store
                .keyring_entries()?
                .into_iter()
                .filter(|entry| entry.seq.is_none())
                .map(|entry| (entry.record_id, entry))
                .collect();
            let mut page = Vec::with_capacity(pull.entries.len());
            for entry in &pull.entries {
                let header = self.verify_envelope(&entry.envelope, stream, true)?;
                let sealed = entry.envelope.ciphertext.as_bytes();
                let record = KeyringRecord::open(&self.secrets.keyring_key, &header.aad(), sealed)
                    .map_err(|error| SyncError::Keyring(error.to_string()))?;
                // A relayed record with our proposal's ID must be our record.
                if let Some(proposal) = proposals.get(entry.envelope.op_id.as_bytes()) {
                    let ours = open_keyring_entry(&self.secrets, self.account_id, proposal)?;
                    if ours.encode() != record.encode() {
                        return Err(SyncError::Keyring(
                            "a relayed record differs from the proposal with its ID".to_owned(),
                        ));
                    }
                }
                self.keyring
                    .apply(record)
                    .map_err(|conflict| SyncError::Keyring(conflict.to_string()))?;
                page.push(KeyringEntry {
                    record_id: *entry.envelope.op_id.as_bytes(),
                    seq: Some(entry.seq.get()),
                    envelope: serde_json::to_string(&entry.envelope)
                        .map_err(|error| SyncError::Keyring(error.to_string()))?,
                });
            }
            let last = pull
                .entries
                .last()
                .map(|entry| (entry.seq, entry.envelope.op_id));
            if let Some((seq, op)) = last {
                self.store.commit_keyring_page(
                    &page,
                    &StreamCursor {
                        stream: *stream.as_bytes(),
                        kind: StreamKind::Keyring,
                        seq: seq.get(),
                        op: Some(*op.as_bytes()),
                    },
                )?;
            }
            if last.is_none_or(|(seq, _)| seq == pull.head) {
                return Ok(());
            }
        }
    }

    fn cursor(&self, stream: &StreamId) -> Result<StreamCursor, SyncError> {
        Ok(self
            .store
            .stream_cursor(stream.as_bytes())?
            .unwrap_or(StreamCursor {
                stream: *stream.as_bytes(),
                kind: if *stream == self.keyring_stream {
                    StreamKind::Keyring
                } else {
                    StreamKind::Project
                },
                seq: 0,
                op: None,
            }))
    }

    /// Fetches the page after `cursor`, checking that it continues the stream.
    /// `None` means the stream does not exist on the relay yet.
    fn fetch_page(
        &self,
        stream: &StreamId,
        cursor: &StreamCursor,
    ) -> Result<Option<Pull>, SyncError> {
        let mut path = format!("/v1/streams/{stream}?after={}&limit={PAGE}", cursor.seq);
        if let Some(op) = cursor.op {
            path.push_str(&format!("&after_op={}", WireOpId::from_bytes(op)));
        }
        let pull: Pull = match self.authorized(|token| self.relay.get(&path, Some(token))) {
            Ok(pull) => pull,
            Err(SyncError::Rejected {
                code: ErrorCode::NotFound,
                ..
            }) if cursor.seq == 0 => return Ok(None),
            Err(SyncError::Rejected {
                code: ErrorCode::InvalidCursor,
                ..
            }) => return Err(SyncError::RelayBehind),
            Err(error) => return Err(error),
        };
        if pull.head.get() < cursor.seq {
            return Err(SyncError::RelayBehind);
        }
        for (offset, entry) in pull.entries.iter().enumerate() {
            if entry.seq.get() != cursor.seq + offset as u64 + 1 || entry.seq > pull.head {
                return Err(SyncError::RelayFault(
                    "the page skips sequence numbers".to_owned(),
                ));
            }
        }
        if pull.entries.is_empty() && pull.head.get() > cursor.seq {
            return Err(SyncError::RelayFault(
                "the page is empty before the head".to_owned(),
            ));
        }
        Ok(Some(pull))
    }

    /// Checks a relayed envelope's version, place, epoch rule, signer
    /// certificate and signature, and returns its header.
    fn verify_envelope(
        &self,
        envelope: &Envelope,
        stream: StreamId,
        keyring: bool,
    ) -> Result<EnvelopeHeader, SyncError> {
        let header = envelope
            .header(self.account_id)
            .map_err(|error| SyncError::RelayFault(error.to_string()))?;
        if envelope.stream != stream || (envelope.key_epoch == 0) != keyring {
            return Err(SyncError::RelayFault(
                "the envelope is in the wrong place".to_owned(),
            ));
        }
        let signer = self.device_key(envelope.device)?;
        verify_signature(
            signer.as_bytes(),
            &header.signature_frame(&envelope.ciphertext),
            envelope.sig.as_bytes(),
        )
        .map_err(|_| SyncError::RelayFault("the envelope signature is invalid".to_owned()))?;
        Ok(header)
    }

    /// The key of an enrolled device, checked against its account certificate.
    fn device_key(&self, device: DeviceId) -> Result<DeviceKey, SyncError> {
        if let Some(key) = self.devices.borrow().get(&device) {
            return Ok(*key);
        }
        let path = format!("/v1/devices/{device}");
        let listed: Device = match self.authorized(|token| self.relay.get(&path, Some(token))) {
            Err(SyncError::Rejected {
                code: ErrorCode::NotFound,
                ..
            }) => {
                return Err(SyncError::RelayFault(
                    "an envelope's signer is not enrolled".to_owned(),
                ));
            }
            other => other?,
        };
        let frame = device_certificate_frame(self.account_id, device, listed.device_key);
        verify_signature(
            &self.enrollment.account_key,
            &frame,
            listed.certificate.as_bytes(),
        )
        .map_err(|_| SyncError::RelayFault("a device certificate is invalid".to_owned()))?;
        if listed.device_id != device {
            return Err(SyncError::RelayFault(
                "the relay returned another device".to_owned(),
            ));
        }
        self.devices.borrow_mut().insert(device, listed.device_key);
        Ok(listed.device_key)
    }

    /// The account's enrolled devices, as the relay lists them.
    pub fn devices(&self) -> Result<Vec<Device>, SyncError> {
        let mut devices = Vec::new();
        let mut after: Option<DeviceId> = None;
        loop {
            let path = match after {
                Some(after) => format!("/v1/devices?after={after}"),
                None => "/v1/devices".to_owned(),
            };
            let page: DeviceList = self.authorized(|token| self.relay.get(&path, Some(token)))?;
            devices.extend(page.devices);
            match page.next_after {
                Some(next) => after = Some(next),
                None => return Ok(devices),
            }
        }
    }

    /// Runs `call` with a session, signing in again once if the session expired.
    fn authorized<R>(
        &self,
        call: impl Fn(&SessionToken) -> Result<R, SyncError>,
    ) -> Result<R, SyncError> {
        let cached = *self.session.borrow();
        let token = match cached {
            Some(token) => token,
            None => self.sign_in()?,
        };
        match call(&token) {
            Err(SyncError::Rejected {
                code: ErrorCode::InvalidToken,
                ..
            }) => call(&self.sign_in()?),
            result => result,
        }
    }

    fn sign_in(&self) -> Result<SessionToken, SyncError> {
        let device_key = DeviceKey::from_bytes(self.enrollment.device_key);
        let challenge: ChallengeResponse = self.relay.post(
            "/v1/challenges",
            &ChallengeRequest {
                action: Action::Session,
                account_id: self.account_id,
                device_id: self.device_id,
                device_key,
            },
            None,
        )?;
        let proof = Proof::from_bytes(
            self.secrets.device.sign(
                &AuthProof {
                    action: Action::Session,
                    origin: &self.origin,
                    account: self.account_id,
                    device: self.device_id,
                    device_key,
                    challenge: challenge.challenge,
                }
                .frame(),
            ),
        );
        let session: Session = self.relay.post(
            "/v1/sessions",
            &SessionRequest {
                challenge: challenge.challenge,
                proof,
            },
            None,
        )?;
        *self.session.borrow_mut() = Some(session.token);
        Ok(session.token)
    }
}

fn parse_envelope(json: &str) -> Result<Envelope, SyncError> {
    from_json(json.as_bytes())
        .map_err(|error| SyncError::Keyring(format!("a stored envelope is invalid: {error}")))
}

/// Opens a stored keyring entry. Stored entries were verified when they
/// arrived or were sealed here.
fn open_keyring_entry(
    secrets: &DeviceSecrets,
    account: SyncAccountId,
    entry: &KeyringEntry,
) -> Result<KeyringRecord, SyncError> {
    let envelope = parse_envelope(&entry.envelope)?;
    let header = envelope
        .header(account)
        .map_err(|error| SyncError::Keyring(error.to_string()))?;
    KeyringRecord::open(
        &secrets.keyring_key,
        &header.aad(),
        envelope.ciphertext.as_bytes(),
    )
    .map_err(|error| SyncError::Keyring(error.to_string()))
}
