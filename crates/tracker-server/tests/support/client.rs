//! A test client with its own account and device keys, speaking HTTP to the
//! router as a real client would.

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tower::ServiceExt as _;
use tracker_proto::{
    AccountKey, Action, AuthProof, BundleKey, BundleKeys, BundleSignature, Challenge, Ciphertext,
    CutManifest, Device, DeviceId, DeviceKey, Envelope, EnvelopeDigest, EnvelopeHeader,
    EnvelopeSignature, Invitation, InvitationId, InvitationSignature, KemAlg, KemCiphertext,
    KemKeyHash, KemPublicKey, KeyBundle, KeyUpdate, KeyUpdateId, KeyUpdateSignature, Origin,
    PersonId, RosterEntry, RosterHash, RosterRecord, RosterSignature, Sequence, StreamId,
    SyncAccountId, WireOpId, device_certificate_frame, manifest_hash,
};
use tracker_server::{Config, SqliteStorage, router};

pub const ORIGIN: &str = "https://relay.example";

pub async fn app(invite_required: bool) -> (Router, SqliteStorage) {
    app_with(Config {
        invite_required,
        ..Config::new(ORIGIN.parse().expect("origin"))
    })
    .await
}

pub async fn app_with(config: Config) -> (Router, SqliteStorage) {
    let storage = SqliteStorage::open(":memory:").await.expect("storage");
    (router(storage.clone(), config), storage)
}

pub async fn call(
    app: &Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    token: Option<&str>,
) -> (StatusCode, Value) {
    call_text(app, method, uri, body.map(|body| body.to_string()), token).await
}

/// As [`call`], with a body that need not be valid JSON.
pub async fn call_text(
    app: &Router,
    method: &str,
    uri: &str,
    body: Option<String>,
    token: Option<&str>,
) -> (StatusCode, Value) {
    let mut request = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let request = match body {
        Some(body) => request
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body)),
        None => request.body(Body::empty()),
    }
    .expect("request");
    let response = app.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1 << 20).await.expect("body");
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("JSON body")
    };
    (status, value)
}

/// An account and one of its devices, with their own keys.
pub struct Client {
    pub account: SigningKey,
    pub device: SigningKey,
    pub device_id: [u8; 16],
}

impl Client {
    pub fn new(account: u8, device: u8) -> Self {
        Self {
            account: SigningKey::from_bytes(&[account; 32]),
            device: SigningKey::from_bytes(&[device; 32]),
            device_id: [device; 16],
        }
    }

    pub fn account_key(&self) -> [u8; 32] {
        self.account.verifying_key().to_bytes()
    }

    pub fn account_id(&self) -> SyncAccountId {
        SyncAccountId::from_bytes(Sha256::digest(self.account_key()).into())
    }

    pub fn device_key(&self) -> DeviceKey {
        DeviceKey::from_bytes(self.device.verifying_key().to_bytes())
    }

    pub fn certificate(&self) -> String {
        let frame = device_certificate_frame(
            self.account_id(),
            DeviceId::from_bytes(self.device_id),
            self.device_key(),
        );
        b64(&self.account.sign(&frame).to_bytes())
    }

    pub fn request(&self, action: &str) -> Value {
        json!({
            "action": action,
            "account_id": self.account_id().to_string(),
            "device_id": DeviceId::from_bytes(self.device_id).to_string(),
            "device_key": self.device_key().to_string(),
        })
    }

    pub async fn challenge(&self, app: &Router, action: &str) -> Challenge {
        let (status, body) = call(
            app,
            "POST",
            "/v1/challenges",
            Some(self.request(action)),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["expires_in"], 60);
        body["challenge"]
            .as_str()
            .expect("challenge")
            .parse()
            .expect("challenge bytes")
    }

    pub fn proof(&self, action: Action, origin: &str, challenge: Challenge) -> String {
        let origin: Origin = origin.parse().expect("origin");
        let frame = AuthProof {
            action,
            origin: &origin,
            account: self.account_id(),
            device: DeviceId::from_bytes(self.device_id),
            device_key: self.device_key(),
            challenge,
        }
        .frame();
        b64(&self.device.sign(&frame).to_bytes())
    }

    pub async fn create(&self, app: &Router, invite: Option<&str>) -> (StatusCode, Value) {
        let challenge = self.challenge(app, "create").await;
        let mut body = json!({
            "challenge": challenge.to_string(),
            "proof": self.proof(Action::Create, ORIGIN, challenge),
            "account_key": b64(&self.account_key()),
            "certificate": self.certificate(),
        });
        if let Some(invite) = invite {
            body["invite_code"] = json!(invite);
        }
        call(app, "POST", "/v1/accounts", Some(body), None).await
    }

    pub async fn join(&self, app: &Router) -> (StatusCode, Value) {
        let challenge = self.challenge(app, "join").await;
        let body = json!({
            "challenge": challenge.to_string(),
            "proof": self.proof(Action::Join, ORIGIN, challenge),
            "certificate": self.certificate(),
        });
        call(app, "POST", "/v1/devices", Some(body), None).await
    }

    /// An envelope for `stream`, signed by this device.
    pub fn envelope(&self, stream: StreamId, op: u8, key_epoch: u32) -> Envelope {
        self.envelope_for(self.account_id(), stream, op, key_epoch)
    }

    /// An envelope for `owner`'s `stream`, signed by this device: for a
    /// member, an envelope of a shared project.
    pub fn envelope_for(
        &self,
        owner: SyncAccountId,
        stream: StreamId,
        op: u8,
        key_epoch: u32,
    ) -> Envelope {
        let header = EnvelopeHeader {
            account: owner,
            stream,
            op_id: WireOpId::from_bytes([op; 32]),
            key_epoch,
            device: DeviceId::from_bytes(self.device_id),
        };
        let ciphertext = Ciphertext::try_from(vec![op; 40]).expect("ciphertext");
        let sig = self
            .device
            .sign(&header.signature_frame(&ciphertext))
            .to_bytes();
        Envelope {
            v: 1,
            stream,
            op_id: header.op_id,
            key_epoch,
            device: header.device,
            ciphertext,
            sig: EnvelopeSignature::from_bytes(sig),
        }
    }

    pub async fn session(&self, app: &Router) -> String {
        let challenge = self.challenge(app, "session").await;
        let body = json!({
            "challenge": challenge.to_string(),
            "proof": self.proof(Action::Session, ORIGIN, challenge),
        });
        let (status, body) = call(app, "POST", "/v1/sessions", Some(body), None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["expires_in"], 900);
        body["token"].as_str().expect("token").to_owned()
    }
}

impl Client {
    /// This device's record, certified by its account.
    pub fn device_record(&self) -> Device {
        Device {
            device_id: DeviceId::from_bytes(self.device_id),
            device_key: self.device_key(),
            certificate: self.certificate().parse().expect("certificate"),
        }
    }

    /// A key bundle of this account and person, published and signed by this
    /// device, with one key for each `(alg, byte, length)`.
    pub fn bundle(&self, person: u8, keys: &[(u8, u8, usize)]) -> KeyBundle {
        let keys = keys
            .iter()
            .map(|&(alg, byte, length)| BundleKey {
                alg: KemAlg::new(alg).expect("alg"),
                kem_public: KemPublicKey::try_from(vec![byte; length]).expect("key"),
            })
            .collect();
        let mut bundle = KeyBundle {
            account_id: self.account_id(),
            account_key: AccountKey::from_bytes(self.account_key()),
            person_id: PersonId::from_bytes([person; 16]),
            keys: BundleKeys::new(keys).expect("keys"),
            device: self.device_record(),
            sig: BundleSignature::from_bytes([0; 64]),
        };
        self.sign(&mut bundle);
        bundle
    }

    /// Signs `bundle` again with this device's key, as it stands.
    pub fn sign(&self, bundle: &mut KeyBundle) {
        bundle.sig =
            BundleSignature::from_bytes(self.device.sign(&bundle.signature_frame()).to_bytes());
    }
}

impl Client {
    /// The type `01` record of this account, as a roster's owner.
    pub fn owner_record(&self, person: u8, epoch: u32) -> RosterRecord {
        RosterRecord::Owner {
            account_key: AccountKey::from_bytes(self.account_key()),
            person_id: PersonId::from_bytes([person; 16]),
            epoch,
        }
    }

    /// The type `02` record that adds this account to a roster.
    pub fn member_record(&self, person: u8, epoch: u32) -> RosterRecord {
        RosterRecord::Member {
            account_id: self.account_id(),
            account_key: AccountKey::from_bytes(self.account_key()),
            person_id: PersonId::from_bytes([person; 16]),
            epoch,
        }
    }

    /// The entry at `index` of this account's roster for `stream`, signed by
    /// this device.
    pub fn roster_entry(
        &self,
        stream: StreamId,
        index: u64,
        prev: RosterHash,
        record: &RosterRecord,
    ) -> RosterEntry {
        let mut entry = RosterEntry {
            v: 1,
            owner: self.account_id(),
            stream,
            index: Sequence::new(index).expect("index"),
            prev,
            device: DeviceId::from_bytes(self.device_id),
            record: record.encode(),
            sig: RosterSignature::from_bytes([0; 64]),
        };
        self.sign_roster(&mut entry);
        entry
    }

    /// Signs `entry` again with this device, as it stands but for `device`.
    pub fn sign_roster(&self, entry: &mut RosterEntry) {
        entry.device = DeviceId::from_bytes(self.device_id);
        let frame = entry.signature_frame().expect("version 1");
        entry.sig = RosterSignature::from_bytes(self.device.sign(&frame).to_bytes());
    }
}

impl Client {
    /// An invitation from this account to `to` for `stream`, with ID `id`,
    /// signed by this device. Its key encapsulation and ciphertext are filler.
    pub fn invitation(&self, to: SyncAccountId, stream: StreamId, id: u8) -> Invitation {
        let mut invitation = Invitation {
            v: 1,
            id: InvitationId::from_bytes([id; 32]),
            from: self.account_id(),
            to,
            stream,
            alg: KemAlg::X_WING,
            device: DeviceId::from_bytes(self.device_id),
            kem_ct: KemCiphertext::try_from(vec![id; 1120]).expect("kem_ct"),
            ciphertext: Ciphertext::try_from(vec![id; 64]).expect("ciphertext"),
            sig: InvitationSignature::from_bytes([0; 64]),
        };
        self.sign_invitation(&mut invitation);
        invitation
    }

    /// Signs `invitation` again with this device's key, as it stands.
    pub fn sign_invitation(&self, invitation: &mut Invitation) {
        let frame = invitation
            .header()
            .expect("version 1")
            .signature_frame(&invitation.kem_ct, &invitation.ciphertext);
        invitation.sig = InvitationSignature::from_bytes(self.device.sign(&frame).to_bytes());
    }
}

impl Client {
    /// A key update from this account to `to` for `stream` at `epoch`, with
    /// ID `id`, signed by this device. Its key encapsulation and ciphertext
    /// are filler.
    pub fn key_update(&self, to: SyncAccountId, stream: StreamId, epoch: u32, id: u8) -> KeyUpdate {
        let mut update = KeyUpdate {
            v: 1,
            id: KeyUpdateId::from_bytes([id; 32]),
            from: self.account_id(),
            to,
            stream,
            epoch,
            alg: KemAlg::X_WING,
            kem_key: KemKeyHash::from_bytes([id; 32]),
            device: DeviceId::from_bytes(self.device_id),
            kem_ct: KemCiphertext::try_from(vec![id; 1120]).expect("kem_ct"),
            ciphertext: Ciphertext::try_from(vec![id; 93]).expect("ciphertext"),
            sig: KeyUpdateSignature::from_bytes([0; 64]),
        };
        self.sign_key_update(&mut update);
        update
    }

    /// Signs `update` again with this device's key, as it stands.
    pub fn sign_key_update(&self, update: &mut KeyUpdate) {
        let frame = update
            .header()
            .expect("version 1")
            .signature_frame(&update.kem_ct, &update.ciphertext);
        update.sig = KeyUpdateSignature::from_bytes(self.device.sign(&frame).to_bytes());
    }

    /// The manifest of this account's project `stream` at `epoch` that lists
    /// `envelopes`, in their owner's stream.
    pub fn manifest(&self, stream: StreamId, epoch: u32, envelopes: &[&Envelope]) -> CutManifest {
        let mut digests: Vec<EnvelopeDigest> = envelopes
            .iter()
            .map(|envelope| envelope.digest(self.account_id()).expect("version 1"))
            .collect();
        digests.sort();
        CutManifest {
            v: 1,
            owner: self.account_id(),
            stream,
            epoch,
            digests,
        }
    }
}

/// The cut record that names `manifest`.
pub fn cut_of(manifest: &CutManifest) -> RosterRecord {
    RosterRecord::Cut {
        epoch: manifest.epoch,
        count: manifest.digests.len() as u64,
        manifest_hash: manifest_hash(
            manifest.owner,
            manifest.stream,
            manifest.epoch,
            &manifest.digests,
        ),
    }
}

pub fn cut_uri(owner: SyncAccountId, stream: StreamId, epoch: u32) -> String {
    format!("/v1/accounts/{owner}/streams/{stream}/cuts/{epoch}")
}

/// Puts `manifest` at its own owner, stream and epoch.
pub async fn put_manifest(
    app: &Router,
    token: &str,
    manifest: &CutManifest,
) -> (StatusCode, Value) {
    call(
        app,
        "PUT",
        &cut_uri(manifest.owner, manifest.stream, manifest.epoch),
        Some(json!(manifest)),
        Some(token),
    )
    .await
}

pub fn key_updates_uri(account: SyncAccountId) -> String {
    format!("/v1/accounts/{account}/key-updates")
}

/// Posts `update` for its `to`.
pub async fn post_key_update(app: &Router, token: &str, update: &KeyUpdate) -> (StatusCode, Value) {
    call(
        app,
        "POST",
        &key_updates_uri(update.to),
        Some(json!(update)),
        Some(token),
    )
    .await
}

pub fn mailbox_uri(account: SyncAccountId) -> String {
    format!("/v1/accounts/{account}/mailbox")
}

/// Posts `invitation` to the mailbox of its `to`.
pub async fn post_invitation(
    app: &Router,
    token: &str,
    invitation: &Invitation,
) -> (StatusCode, Value) {
    call(
        app,
        "POST",
        &mailbox_uri(invitation.to),
        Some(json!(invitation)),
        Some(token),
    )
    .await
}

pub fn roster_uri(owner: SyncAccountId, stream: StreamId) -> String {
    format!("/v1/accounts/{owner}/streams/{stream}/roster")
}

/// Posts `entry` to its roster, after head `if_head`.
pub async fn post_roster(
    app: &Router,
    token: &str,
    entry: &RosterEntry,
    if_head: u64,
) -> (StatusCode, Value) {
    let body = json!({ "entry": entry, "if_head": if_head.to_string() });
    call(
        app,
        "POST",
        &roster_uri(entry.owner, entry.stream),
        Some(body),
        Some(token),
    )
    .await
}

/// As [`post_roster`], with `returned`, as repair posts a cut or device cut.
pub async fn post_returned_roster(
    app: &Router,
    token: &str,
    entry: &RosterEntry,
    if_head: u64,
) -> (StatusCode, Value) {
    let body = json!({ "entry": entry, "if_head": if_head.to_string(), "returned": true });
    call(
        app,
        "POST",
        &roster_uri(entry.owner, entry.stream),
        Some(body),
        Some(token),
    )
    .await
}

/// Shares `owner`'s project `stream`: creates its roster with `owner` as
/// person 1 and adds each member as the next person, at epoch 1. Returns the
/// entries.
pub async fn share(
    app: &Router,
    owner_token: &str,
    owner: &Client,
    stream: StreamId,
    members: &[&Client],
) -> Vec<RosterEntry> {
    let mut entries =
        vec![owner.roster_entry(stream, 1, RosterHash::ZERO, &owner.owner_record(1, 1))];
    for (at, member) in members.iter().enumerate() {
        let prev = entries[at].chain_hash().expect("version 1");
        let person = u8::try_from(at + 2).expect("few members");
        entries.push(owner.roster_entry(
            stream,
            at as u64 + 2,
            prev,
            &member.member_record(person, 1),
        ));
    }
    for (head, entry) in entries.iter().enumerate() {
        let (status, body) = post_roster(app, owner_token, entry, head as u64).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    entries
}

pub fn b64(bytes: &[u8]) -> String {
    // The protocol's canonical base64url, through proto types of each length.
    match bytes.len() {
        32 => DeviceKey::from_bytes(bytes.try_into().expect("32")).to_string(),
        64 => tracker_proto::Certificate::from_bytes(bytes.try_into().expect("64")).to_string(),
        length => panic!("no test encoding for {length} bytes"),
    }
}

pub fn keyring_stream(account: SyncAccountId) -> String {
    let digest: [u8; 32] = Sha256::new()
        .chain_update(b"tracker/v1/keyring-stream")
        .chain_update(account.as_bytes())
        .finalize()
        .into();
    tracker_proto::StreamId::from_bytes(digest).to_string()
}

pub fn code(body: &Value) -> &str {
    body["code"].as_str().unwrap_or_default()
}
