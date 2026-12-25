//! A stand-in for the relay's device list routes (docs/sync-wire-protocol.md,
//! "Removing a device"), in front of the relay in process, which does not
//! keep device lists yet. It answers `Info` with `device_list`, serves and
//! appends each account's list with the checks of "Device list checks",
//! keeps device manifests, and refuses every other route to a device that the
//! list removed or retired or does not hold, as "What the relay refuses a
//! device" says. It learns which account and device a session belongs to by
//! watching sign-ins, and the account key from account creation.
//!
//! Push checks against device manifests are not built: the relay in process
//! takes whatever a removed device signs, as a dishonest relay would.

#![allow(clippy::expect_used, dead_code)]

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use tracker_crypto::{AccountSecrets, DeviceSigningKey, RecoveryPhrase, verify_signature};
use tracker_proto::{
    AccountKey, ChallengeRequest, ChallengeResponse, CreateAccount, DeviceId, DeviceKey,
    DeviceListChain, DeviceListEntry, DeviceListKey, DeviceListPull, DeviceListPush,
    DeviceListRecord, DeviceListSignature, DeviceListSigners, DeviceManifest, DeviceState,
    DigestPage, EnvelopeDigest, Sequence, Session, SessionRequest, SyncAccountId, from_json,
};
use tracker_sync::{Method, Request, Response, Transport, TransportError};

pub struct Ed25519;

impl DeviceListSigners for Ed25519 {
    fn verifies(&self, key: &DeviceListKey, message: &[u8], sig: &DeviceListSignature) -> bool {
        verify_signature(key.as_bytes(), message, sig.as_bytes()).is_ok()
    }
}

#[derive(Default)]
pub struct State {
    challenges: HashMap<String, (SyncAccountId, DeviceId)>,
    sessions: HashMap<String, (SyncAccountId, DeviceId)>,
    keys: HashMap<SyncAccountId, AccountKey>,
    pub lists: HashMap<SyncAccountId, Vec<DeviceListEntry>>,
    pub manifests: HashMap<(SyncAccountId, DeviceId), Vec<EnvelopeDigest>>,
    /// Answers `GET /v1/device-list` with `404` as if the list were lost.
    pub hide_list: bool,
    /// Serves at most this many entries of each list, as a relay restored
    /// from an older backup.
    pub serve_at_most: Option<usize>,
    /// Answers manifest reads with `404`.
    pub hide_manifests: bool,
}

/// The relay in process with device lists in front of it.
#[derive(Clone)]
pub struct DeviceLists<T> {
    pub inner: T,
    pub state: Arc<Mutex<State>>,
    /// Drops this many appends before they reach the list, as a lost
    /// connection.
    pub drop_appends: Arc<AtomicUsize>,
    /// Runs once before the first append that reaches the list.
    pub before_append: Arc<Mutex<Option<Hook>>>,
}

pub type Hook = Box<dyn FnOnce() + Send>;

impl<T: Transport> DeviceLists<T> {
    pub fn new(inner: T) -> Self {
        Self {
            inner,
            state: Arc::new(Mutex::new(State::default())),
            drop_appends: Arc::new(AtomicUsize::new(0)),
            before_append: Arc::new(Mutex::new(None)),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().expect("state")
    }

    /// The verified list of `account`, as the relay holds it.
    pub fn chain(&self, account: SyncAccountId) -> Option<DeviceListChain> {
        let state = self.state();
        let entries = state.lists.get(&account)?;
        let key = *state.keys.get(&account)?;
        Some(verified_prefix(key, entries))
    }

    /// Learns the account key of an account created before this stand-in
    /// was in front of the relay.
    pub fn learn_account(&self, phrase: &RecoveryPhrase) {
        let key = AccountKey::from_bytes(AccountSecrets::from_phrase(phrase).account_public());
        self.state().keys.insert(key.sync_account_id(), key);
    }

    /// Stores an entry without any check, as a dishonest relay.
    pub fn inject(&self, account: SyncAccountId, entry: DeviceListEntry) {
        self.state().lists.entry(account).or_default().push(entry);
    }

    /// Appends an entry with the relay's checks, but no bearer.
    pub fn append(&self, entry: DeviceListEntry) -> Result<(), u16> {
        let mut state = self.state();
        let head = state.lists.get(&entry.account).map_or(0, Vec::len) as u64;
        let push = DeviceListPush {
            entry,
            if_head: Sequence::new(head).expect("head"),
            returned: false,
        };
        state
            .append(&push)
            .map(|_| ())
            .map_err(|(status, _)| status)
    }

    /// Stores a device manifest without a bearer.
    pub fn put_manifest(
        &self,
        account: SyncAccountId,
        device: DeviceId,
        digests: Vec<EnvelopeDigest>,
    ) {
        self.state().manifests.insert((account, device), digests);
    }

    fn answer(&self, request: &Request<'_>, query: &str, path: &str) -> Option<Response> {
        let bearer = request
            .token
            .and_then(|token| self.state().sessions.get(&token.to_base64url()).copied());
        if let Some((account, device)) = bearer {
            let state = self.state();
            if let Some(entries) = state.lists.get(&account)
                && let Some(key) = state.keys.get(&account)
            {
                let chain = verified_prefix(*key, entries);
                let list_route = path == "/v1/device-list";
                let refusal = match chain.state(device) {
                    Some(DeviceState::Live) => None,
                    _ if list_route && request.method == Method::Get => None,
                    None if list_route && request.method == Method::Post => None,
                    None => Some("device_not_listed"),
                    Some(_) => Some("device_removed"),
                };
                if let Some(code) = refusal {
                    return Some(error(403, code));
                }
            }
        }
        let (account, _) = bearer?;
        let param = |name: &str| -> u64 {
            query
                .split('&')
                .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
                .map_or(0, |value| value.parse().expect("number"))
        };
        if path == "/v1/device-list" && request.method == Method::Get {
            let state = self.state();
            if state.hide_list {
                return Some(error(404, "not_found"));
            }
            let Some(entries) = state.lists.get(&account) else {
                return Some(error(404, "not_found"));
            };
            let served = state
                .serve_at_most
                .map_or(entries.len(), |most| most.min(entries.len()));
            let after = param("after") as usize;
            let limit = param("limit").max(1) as usize;
            let page = DeviceListPull {
                head: Sequence::new(served as u64).expect("head"),
                entries: entries[after.min(served)..served.min(after + limit)].to_vec(),
            };
            return Some(ok(&page));
        }
        if path == "/v1/device-list" && request.method == Method::Post {
            let push: DeviceListPush =
                from_json(request.body.as_deref().expect("body")).expect("a list push");
            if push.entry.account != account {
                return Some(error(400, "invalid_request"));
            }
            let hook = self.before_append.lock().expect("hook").take();
            if let Some(hook) = hook {
                hook();
            }
            return Some(match self.state().append(&push) {
                Ok(entry) => ok(&entry),
                Err((status, code)) => error(status, code),
            });
        }
        if let Some(device) = path.strip_prefix("/v1/device-list/manifests/") {
            let device: DeviceId = device.parse().expect("device ID");
            let mut state = self.state();
            if request.method == Method::Put {
                let manifest: DeviceManifest =
                    from_json(request.body.as_deref().expect("body")).expect("a manifest");
                state.manifests.insert((account, device), manifest.digests);
                return Some(ok(&serde_json::json!({})));
            }
            if state.hide_manifests {
                return Some(error(404, "not_found"));
            }
            let Some(digests) = state.manifests.get(&(account, device)) else {
                return Some(error(404, "not_found"));
            };
            let after = param("after") as usize;
            let limit = param("limit").max(1) as usize;
            let end = digests.len().min(after + limit);
            let page = DigestPage {
                count: digests.len() as u64,
                digests: digests[after.min(end)..end].to_vec(),
                next_after: (end < digests.len()).then_some(end as u64),
            };
            return Some(ok(&page));
        }
        None
    }
}

impl State {
    /// "Device list checks": a replayed entry is returned unchanged.
    fn append(&mut self, push: &DeviceListPush) -> Result<DeviceListEntry, (u16, &'static str)> {
        let account = push.entry.account;
        let key = *self.keys.get(&account).ok_or((404, "not_found"))?;
        let entries = self.lists.entry(account).or_default();
        let index = push.entry.index.get() as usize;
        if index >= 1 && index <= entries.len() {
            return if entries[index - 1] == push.entry {
                Ok(push.entry.clone())
            } else {
                Err((409, "head_changed"))
            };
        }
        if push.if_head.get() != entries.len() as u64 {
            return Err((409, "head_changed"));
        }
        let chain = verified_prefix(key, entries);
        let change = chain.verify_next(&push.entry, &Ed25519).map_err(|error| {
            if error.is_unknown_type() {
                (400, "unsupported_version")
            } else {
                (400, "invalid_request")
            }
        })?;
        if let DeviceListRecord::Remove {
            device_id,
            count,
            manifest_hash,
            ..
        } = change.record
        {
            let stored = self.manifests.get(&(account, device_id));
            let fits = stored.is_some_and(|digests| {
                digests.len() as u64 == count
                    && tracker_proto::device_manifest_hash(account, device_id, digests)
                        == manifest_hash
            });
            if !fits {
                return Err((409, "head_changed"));
            }
        }
        self.lists
            .get_mut(&account)
            .expect("list")
            .push(push.entry.clone());
        Ok(push.entry.clone())
    }
}

impl<T: Transport> Transport for DeviceLists<T> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        let (path, query) = request
            .path
            .split_once('?')
            .map_or((request.path.clone(), String::new()), |(path, query)| {
                (path.to_owned(), query.to_owned())
            });
        if path.starts_with("/v1/device-list") {
            if path == "/v1/device-list"
                && request.method == Method::Post
                && self.drop_appends.load(Ordering::SeqCst) > 0
            {
                self.drop_appends.fetch_sub(1, Ordering::SeqCst);
                return Err(TransportError::Offline("connection dropped".to_owned()));
            }
            return Ok(self
                .answer(&request, &query, &path)
                .unwrap_or_else(|| error(401, "invalid_token")));
        }
        if let Some(refused) = self.answer(&request, &query, &path) {
            return Ok(refused);
        }
        let method = request.method;
        let body = request.body.clone();
        if method == Method::Post && path == "/v1/accounts" {
            let create: CreateAccount = from_json(body.as_deref().expect("body")).expect("create");
            self.state()
                .keys
                .insert(create.account_key.sync_account_id(), create.account_key);
        }
        let mut response = self.inner.send(request)?;
        if response.status != 200 {
            return Ok(response);
        }
        match (method, path.as_str()) {
            (Method::Get, "/v1/info") => {
                let mut info: serde_json::Value =
                    serde_json::from_slice(&response.body).expect("info");
                info["device_list"] = serde_json::Value::Bool(true);
                if info
                    .get("max_cut_digests")
                    .is_none_or(serde_json::Value::is_null)
                {
                    info["max_cut_digests"] = serde_json::json!(100_000);
                }
                response.body = serde_json::to_vec(&info).expect("info");
            }
            (Method::Post, "/v1/challenges") => {
                let asked: ChallengeRequest =
                    from_json(body.as_deref().expect("body")).expect("challenge request");
                let answer: ChallengeResponse = from_json(&response.body).expect("challenge");
                self.state().challenges.insert(
                    answer.challenge.to_base64url(),
                    (asked.account_id, asked.device_id),
                );
            }
            (Method::Post, "/v1/sessions") => {
                let asked: SessionRequest =
                    from_json(body.as_deref().expect("body")).expect("session request");
                let session: Session = from_json(&response.body).expect("session");
                let mut state = self.state();
                if let Some(ids) = state
                    .challenges
                    .get(&asked.challenge.to_base64url())
                    .copied()
                {
                    state.sessions.insert(session.token.to_base64url(), ids);
                }
            }
            _ => {}
        }
        Ok(response)
    }
}

/// The list up to the first entry that does not verify: an entry injected
/// without checks may not.
fn verified_prefix(key: AccountKey, entries: &[DeviceListEntry]) -> DeviceListChain {
    let mut chain = DeviceListChain::new(key);
    for entry in entries {
        if chain.append(entry, &Ed25519).is_err() {
            break;
        }
    }
    chain
}

fn ok(value: &impl serde::Serialize) -> Response {
    Response {
        status: 200,
        body: serde_json::to_vec(value).expect("JSON"),
        retry_after: None,
        request_id: None,
    }
}

fn error(status: u16, code: &str) -> Response {
    Response {
        status,
        body: format!(r#"{{"code":"{code}"}}"#).into_bytes(),
        retry_after: None,
        request_id: None,
    }
}

/// An entry that follows `chain`, signed with the account key of `phrase`.
pub fn account_entry(
    phrase: &RecoveryPhrase,
    chain: &DeviceListChain,
    record: DeviceListRecord,
) -> DeviceListEntry {
    let account = AccountSecrets::from_phrase(phrase);
    signed(chain, record, |frame| {
        account.sign_device_certificate(frame)
    })
}

/// An entry that follows `chain`, signed with a device's own key.
pub fn device_entry(
    device: &DeviceSigningKey,
    chain: &DeviceListChain,
    record: DeviceListRecord,
) -> DeviceListEntry {
    signed(chain, record, |frame| device.sign(frame))
}

fn signed(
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

/// The account of `phrase`.
pub fn account_of(phrase: &RecoveryPhrase) -> SyncAccountId {
    SyncAccountId::from_bytes(AccountSecrets::from_phrase(phrase).sync_account_id())
}

pub fn add_record(device: DeviceId, key: DeviceKey) -> DeviceListRecord {
    DeviceListRecord::Add {
        device_id: device,
        device_key: key,
        time: 1_800_000_000,
    }
}
