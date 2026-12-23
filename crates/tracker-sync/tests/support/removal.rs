//! A relay that serves what a correct relay never would, for the tests of
//! what a member's device does then (docs/sync-wire-protocol.md, "Removing a
//! member"): a manifest that is not the one the cut names, and key updates
//! that the relay's own checks would refuse, as from a member or with a
//! field altered after signing. It stands in front of the in-process relay,
//! which serves everything else, removals and cuts included. Key updates are
//! kept in memory, so that a test serves only those it posted here; a
//! manifest is served from memory only for an epoch a test set one for. It
//! knows each bearer's account from the sessions it saw signed in, and
//! checks no authorization and no limits.

#![allow(clippy::expect_used, dead_code)]

use std::{collections::HashMap, sync::Mutex};

use tracker_proto::{CutPage, EnvelopeDigest, KeyUpdate, KeyUpdates, from_json};
use tracker_sync::{Method, Request, Response, Transport, TransportError};

use super::InProcess;

#[derive(Default)]
struct State {
    /// Challenge → account, from `POST /v1/challenges`.
    challenges: HashMap<String, String>,
    /// Session token → account, from `POST /v1/sessions`.
    tokens: HashMap<String, String>,
    /// `owner/stream/epoch`, as the path names them → digests.
    manifests: HashMap<String, Vec<EnvelopeDigest>>,
    /// Each with the account it was posted to, as the path names it.
    key_updates: Vec<(String, KeyUpdate)>,
}

pub struct RemovalRelay {
    pub inner: InProcess,
    state: Mutex<State>,
}

fn json_string(value: &impl serde::Serialize) -> String {
    serde_json::to_value(value)
        .expect("JSON")
        .as_str()
        .expect("a string")
        .to_owned()
}

fn respond(status: u16, body: Vec<u8>) -> Response {
    Response {
        status,
        body,
        retry_after: None,
        request_id: None,
    }
}

fn not_found() -> Response {
    respond(404, br#"{"code":"not_found"}"#.to_vec())
}

fn query<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    query
        .split('&')
        .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
}

impl RemovalRelay {
    pub fn new(inner: InProcess) -> Self {
        Self {
            inner,
            state: Mutex::new(State::default()),
        }
    }

    /// Stores a manifest as given, without the checks a relay makes.
    pub fn set_manifest(
        &self,
        owner: tracker_proto::SyncAccountId,
        stream: tracker_proto::StreamId,
        epoch: u32,
        digests: Vec<EnvelopeDigest>,
    ) {
        self.state
            .lock()
            .expect("lock")
            .manifests
            .insert(format!("{owner}/{stream}/{epoch}"), digests);
    }

    /// The key updates held for every account.
    pub fn key_updates(&self) -> Vec<KeyUpdate> {
        let state = self.state.lock().expect("lock");
        state
            .key_updates
            .iter()
            .map(|(_, update)| update.clone())
            .collect()
    }

    fn bearer(&self, request: &Request<'_>) -> Option<String> {
        let token = request.token?.to_base64url();
        self.state.lock().expect("lock").tokens.get(&token).cloned()
    }

    fn removal_route(&self, request: &Request<'_>) -> Option<Response> {
        let (path, query_text) = request
            .path
            .split_once('?')
            .unwrap_or((request.path.as_str(), ""));
        let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        let mut state = self.state.lock().expect("lock");
        match (request.method, parts.as_slice()) {
            // PUT/GET /v1/accounts/{owner}/streams/{id}/cuts/{epoch}
            (method, ["v1", "accounts", owner, "streams", stream, "cuts", epoch]) => {
                let key = format!("{owner}/{stream}/{epoch}");
                if method == Method::Put {
                    return None;
                }
                let digests = state.manifests.get(&key)?.clone();
                let after: usize = query(query_text, "after").map_or(0, |n| n.parse().expect("n"));
                let limit: usize =
                    query(query_text, "limit").map_or(1024, |n| n.parse().expect("n"));
                let page: Vec<EnvelopeDigest> =
                    digests.iter().skip(after).take(limit).copied().collect();
                let end = after + page.len();
                let page = CutPage {
                    epoch: epoch.parse().expect("epoch"),
                    count: digests.len() as u64,
                    digests: page,
                    next_after: (end < digests.len()).then_some(end as u64),
                };
                Some(respond(200, serde_json::to_vec(&page).expect("JSON")))
            }
            // POST /v1/accounts/{account}/key-updates
            (Method::Post, ["v1", "accounts", account, "key-updates"]) => {
                let update: KeyUpdate = from_json(request.body.as_deref()?).expect("update");
                state.key_updates.retain(|(_, held)| {
                    (held.from, held.stream, held.to, held.epoch)
                        != (update.from, update.stream, update.to, update.epoch)
                });
                state
                    .key_updates
                    .push(((*account).to_owned(), update.clone()));
                Some(respond(200, serde_json::to_vec(&update).expect("JSON")))
            }
            // GET /v1/key-updates?after=ID&limit=N
            (Method::Get, ["v1", "key-updates"]) => {
                drop(state);
                let bearer = self.bearer(request)?;
                let state = self.state.lock().expect("lock");
                let after: Option<[u8; 32]> = query(query_text, "after").map(|after| {
                    *serde_json::from_value::<tracker_proto::KeyUpdateId>(after.into())
                        .expect("an ID")
                        .as_bytes()
                });
                let limit: usize =
                    query(query_text, "limit").map_or(256, |n| n.parse().expect("n"));
                let mut own: Vec<KeyUpdate> = state
                    .key_updates
                    .iter()
                    .filter(|(account, _)| *account == bearer)
                    .map(|(_, update)| update)
                    .filter(|update| after.is_none_or(|after| *update.id.as_bytes() > after))
                    .cloned()
                    .collect();
                own.sort_by_key(|update| *update.id.as_bytes());
                let more = own.len() > limit;
                own.truncate(limit);
                let page = KeyUpdates {
                    next_after: more.then(|| own.last().expect("a page").id),
                    updates: own,
                };
                Some(respond(200, serde_json::to_vec(&page).expect("JSON")))
            }
            // DELETE /v1/key-updates/{id}
            (Method::Delete, ["v1", "key-updates", id]) => {
                state
                    .key_updates
                    .retain(|(_, update)| json_string(&update.id) != *id);
                Some(respond(200, b"{}".to_vec()))
            }
            _ => None,
        }
    }
}

impl Transport for RemovalRelay {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        let key_updates =
            request.path.starts_with("/v1/key-updates") || request.path.ends_with("/key-updates");
        if key_updates || request.path.contains("/cuts/") {
            match self.removal_route(&request) {
                Some(response) => return Ok(response),
                None if key_updates => return Ok(not_found()),
                // A manifest no test set: the relay's own.
                None => {}
            }
        }
        let challenge = request.method == Method::Post && request.path == "/v1/challenges";
        let session = request.method == Method::Post && request.path == "/v1/sessions";
        let sent: Option<serde_json::Value> = request
            .body
            .as_deref()
            .and_then(|body| serde_json::from_slice(body).ok());
        let response = self.inner.send(request)?;
        if response.status == 200 && (challenge || session) {
            let answer: serde_json::Value = serde_json::from_slice(&response.body).expect("JSON");
            let sent = sent.expect("a body");
            let mut state = self.state.lock().expect("lock");
            let text = |value: &serde_json::Value| value.as_str().expect("a string").to_owned();
            if challenge {
                state
                    .challenges
                    .insert(text(&answer["challenge"]), text(&sent["account_id"]));
            } else if let Some(account) = state.challenges.get(&text(&sent["challenge"])).cloned() {
                state.tokens.insert(text(&answer["token"]), account);
            }
        }
        Ok(response)
    }
}
