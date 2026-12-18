//! Enrollment and sessions over HTTP, as a client would use them.

#![allow(clippy::expect_used)]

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
    Action, AuthProof, Challenge, DeviceId, DeviceKey, Origin, SyncAccountId,
    device_certificate_frame,
};
use tracker_server::{Config, SqliteStorage, Storage, router};

const ORIGIN: &str = "https://relay.example";

async fn app(invite_required: bool) -> (Router, SqliteStorage) {
    let storage = SqliteStorage::open(":memory:").await.expect("storage");
    let config = Config {
        origin: ORIGIN.parse().expect("origin"),
        invite_required,
    };
    (router(storage.clone(), config), storage)
}

async fn call(
    app: &Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    token: Option<&str>,
) -> (StatusCode, Value) {
    let mut request = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let request = match body {
        Some(body) => request
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string())),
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
struct Client {
    account: SigningKey,
    device: SigningKey,
    device_id: [u8; 16],
}

impl Client {
    fn new(account: u8, device: u8) -> Self {
        Self {
            account: SigningKey::from_bytes(&[account; 32]),
            device: SigningKey::from_bytes(&[device; 32]),
            device_id: [device; 16],
        }
    }

    fn account_key(&self) -> [u8; 32] {
        self.account.verifying_key().to_bytes()
    }

    fn account_id(&self) -> SyncAccountId {
        SyncAccountId::from_bytes(Sha256::digest(self.account_key()).into())
    }

    fn device_key(&self) -> DeviceKey {
        DeviceKey::from_bytes(self.device.verifying_key().to_bytes())
    }

    fn certificate(&self) -> String {
        let frame = device_certificate_frame(
            self.account_id(),
            DeviceId::from_bytes(self.device_id),
            self.device_key(),
        );
        b64(&self.account.sign(&frame).to_bytes())
    }

    fn request(&self, action: &str) -> Value {
        json!({
            "action": action,
            "account_id": self.account_id().to_string(),
            "device_id": DeviceId::from_bytes(self.device_id).to_string(),
            "device_key": self.device_key().to_string(),
        })
    }

    async fn challenge(&self, app: &Router, action: &str) -> Challenge {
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

    fn proof(&self, action: Action, origin: &str, challenge: Challenge) -> String {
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

    async fn create(&self, app: &Router, invite: Option<&str>) -> (StatusCode, Value) {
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

    async fn join(&self, app: &Router) -> (StatusCode, Value) {
        let challenge = self.challenge(app, "join").await;
        let body = json!({
            "challenge": challenge.to_string(),
            "proof": self.proof(Action::Join, ORIGIN, challenge),
            "certificate": self.certificate(),
        });
        call(app, "POST", "/v1/devices", Some(body), None).await
    }

    async fn session(&self, app: &Router) -> String {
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

fn b64(bytes: &[u8]) -> String {
    // The protocol's canonical base64url, through proto types of each length.
    match bytes.len() {
        32 => DeviceKey::from_bytes(bytes.try_into().expect("32")).to_string(),
        64 => tracker_proto::Certificate::from_bytes(bytes.try_into().expect("64")).to_string(),
        length => panic!("no test encoding for {length} bytes"),
    }
}

fn keyring_stream(account: SyncAccountId) -> String {
    let digest: [u8; 32] = Sha256::new()
        .chain_update(b"tracker/v1/keyring-stream")
        .chain_update(account.as_bytes())
        .finalize()
        .into();
    tracker_proto::StreamId::from_bytes(digest).to_string()
}

fn code(body: &Value) -> &str {
    body["code"].as_str().unwrap_or_default()
}

#[tokio::test]
async fn an_account_is_created_with_a_signed_challenge() {
    let (app, _) = app(false).await;
    let client = Client::new(1, 11);

    let (status, body) = client.create(&app, None).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["account_id"], client.account_id().to_string());
    assert_eq!(body["keyring_stream"], keyring_stream(client.account_id()));
    // Creating again with a fresh challenge returns the same account.
    assert_eq!(client.create(&app, None).await, (status, body));
}

#[tokio::test]
async fn a_proof_must_be_valid_for_this_relay_action_and_challenge() {
    let (app, _) = app(false).await;
    let client = Client::new(1, 11);
    let mut cases = Vec::new();

    let challenge = client.challenge(&app, "create").await;
    cases.push((
        "another origin",
        client.proof(Action::Create, "https://other.example", challenge),
        challenge,
    ));
    let challenge = client.challenge(&app, "create").await;
    cases.push((
        "another action",
        client.proof(Action::Session, ORIGIN, challenge),
        challenge,
    ));
    let challenge = client.challenge(&app, "session").await;
    cases.push((
        "a session challenge",
        client.proof(Action::Create, ORIGIN, challenge),
        challenge,
    ));
    let challenge = client.challenge(&app, "create").await;
    let wrong_signer = Client::new(1, 12);
    cases.push((
        "another key",
        wrong_signer.proof(Action::Create, ORIGIN, challenge),
        challenge,
    ));
    cases.push((
        "an unknown challenge",
        client.proof(Action::Create, ORIGIN, Challenge::from_bytes([3; 32])),
        Challenge::from_bytes([3; 32]),
    ));

    for (case, proof, challenge) in cases {
        let body = json!({
            "challenge": challenge.to_string(),
            "proof": proof,
            "account_key": b64(&client.account_key()),
            "certificate": client.certificate(),
        });
        let (status, body) = call(&app, "POST", "/v1/accounts", Some(body), None).await;
        assert_eq!(
            (status, code(&body)),
            (StatusCode::UNAUTHORIZED, "invalid_proof"),
            "{case}"
        );
    }
}

#[tokio::test]
async fn a_challenge_cannot_be_replayed() {
    let (app, _) = app(false).await;
    let client = Client::new(1, 11);
    let challenge = client.challenge(&app, "create").await;
    let body = json!({
        "challenge": challenge.to_string(),
        "proof": client.proof(Action::Create, ORIGIN, challenge),
        "account_key": b64(&client.account_key()),
        "certificate": client.certificate(),
    });

    let (first, _) = call(&app, "POST", "/v1/accounts", Some(body.clone()), None).await;
    let (second, replayed) = call(&app, "POST", "/v1/accounts", Some(body), None).await;

    assert_eq!(first, StatusCode::OK);
    assert_eq!(
        (second, code(&replayed)),
        (StatusCode::UNAUTHORIZED, "invalid_proof")
    );
}

#[tokio::test]
async fn the_account_key_and_certificate_must_match_the_account() {
    let (app, _) = app(false).await;
    let client = Client::new(1, 11);
    let impostor = Client::new(2, 11);

    let challenge = client.challenge(&app, "create").await;
    let wrong_key = json!({
        "challenge": challenge.to_string(),
        "proof": client.proof(Action::Create, ORIGIN, challenge),
        "account_key": b64(&impostor.account_key()),
        "certificate": client.certificate(),
    });
    let challenge = client.challenge(&app, "create").await;
    let wrong_certificate = json!({
        "challenge": challenge.to_string(),
        "proof": client.proof(Action::Create, ORIGIN, challenge),
        "account_key": b64(&client.account_key()),
        "certificate": impostor.certificate(),
    });

    for body in [wrong_key, wrong_certificate] {
        let (status, body) = call(&app, "POST", "/v1/accounts", Some(body), None).await;
        assert_eq!(
            (status, code(&body)),
            (StatusCode::UNAUTHORIZED, "invalid_proof")
        );
    }
}

#[tokio::test]
async fn an_invite_is_needed_when_the_relay_requires_one() {
    let (app, storage) = app(true).await;
    let invite = DeviceKey::from_bytes([42; 32]).to_string();
    storage
        .add_invite(&Sha256::digest([42; 32]).into())
        .await
        .expect("invite");

    let (missing, body) = Client::new(1, 11).create(&app, None).await;
    assert_eq!(
        (missing, code(&body)),
        (StatusCode::FORBIDDEN, "invalid_invite")
    );
    let unknown = DeviceKey::from_bytes([43; 32]).to_string();
    let (wrong, body) = Client::new(1, 11).create(&app, Some(&unknown)).await;
    assert_eq!(
        (wrong, code(&body)),
        (StatusCode::FORBIDDEN, "invalid_invite")
    );

    assert_eq!(
        Client::new(1, 11).create(&app, Some(&invite)).await.0,
        StatusCode::OK
    );
    let (reused, body) = Client::new(2, 21).create(&app, Some(&invite)).await;
    assert_eq!(
        (reused, code(&body)),
        (StatusCode::FORBIDDEN, "invalid_invite")
    );
}

#[tokio::test]
async fn a_certified_device_joins_and_keeps_its_key() {
    let (app, _) = app(false).await;
    let first = Client::new(1, 11);
    first.create(&app, None).await;

    let (status, body) = Client::new(1, 12).join(&app).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["keyring_stream"], keyring_stream(first.account_id()));

    // A device certified by another account is refused.
    let mut foreign = Client::new(1, 13);
    foreign.account = SigningKey::from_bytes(&[2; 32]);
    let challenge = Client::new(1, 13).challenge(&app, "join").await;
    let body = json!({
        "challenge": challenge.to_string(),
        "proof": Client::new(1, 13).proof(Action::Join, ORIGIN, challenge),
        "certificate": foreign.certificate(),
    });
    let (status, body) = call(&app, "POST", "/v1/devices", Some(body), None).await;
    assert_eq!(
        (status, code(&body)),
        (StatusCode::UNAUTHORIZED, "invalid_proof")
    );

    // The same device ID with another key is a conflict.
    let mut rebound = Client::new(1, 12);
    rebound.device = SigningKey::from_bytes(&[99; 32]);
    let (status, body) = rebound.join(&app).await;
    assert_eq!(
        (status, code(&body)),
        (StatusCode::CONFLICT, "identity_conflict")
    );

    let (status, body) = Client::new(5, 51).join(&app).await;
    assert_eq!((status, code(&body)), (StatusCode::NOT_FOUND, "not_found"));
}

#[tokio::test]
async fn a_session_token_reads_only_its_own_accounts_devices() {
    let (app, _) = app(false).await;
    let alice = Client::new(1, 11);
    alice.create(&app, None).await;
    Client::new(1, 12).join(&app).await;
    let bob = Client::new(2, 21);
    bob.create(&app, None).await;
    let token = alice.session(&app).await;

    let (status, device) = call(
        &app,
        "GET",
        &format!("/v1/devices/{}", DeviceId::from_bytes([12; 16])),
        None,
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        device["device_key"],
        Client::new(1, 12).device_key().to_string()
    );

    let (status, page) = call(&app, "GET", "/v1/devices?limit=1", None, Some(&token)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["devices"].as_array().expect("devices").len(), 1);
    let after = page["next_after"].as_str().expect("more devices");
    let (_, rest) = call(
        &app,
        "GET",
        &format!("/v1/devices?after={after}&limit=1"),
        None,
        Some(&token),
    )
    .await;
    assert_eq!(
        rest["devices"][0]["device_id"],
        DeviceId::from_bytes([12; 16]).to_string()
    );
    assert_eq!(rest["next_after"], Value::Null);

    // Bob's device is not visible to Alice.
    let bobs = format!("/v1/devices/{}", DeviceId::from_bytes([21; 16]));
    let (status, body) = call(&app, "GET", &bobs, None, Some(&token)).await;
    assert_eq!((status, code(&body)), (StatusCode::NOT_FOUND, "not_found"));
}

#[tokio::test]
async fn device_routes_need_a_valid_token() {
    let (app, _) = app(false).await;
    let unknown = DeviceKey::from_bytes([7; 32]).to_string();

    for token in [None, Some("not-a-token"), Some(unknown.as_str())] {
        let (status, body) = call(&app, "GET", "/v1/devices", None, token).await;
        assert_eq!(
            (status, code(&body)),
            (StatusCode::UNAUTHORIZED, "invalid_token"),
            "{token:?}"
        );
    }
}

#[tokio::test]
async fn a_session_needs_an_enrolled_device() {
    let (app, _) = app(false).await;
    Client::new(1, 11).create(&app, None).await;
    let stranger = Client::new(1, 19);
    let challenge = stranger.challenge(&app, "session").await;
    let body = json!({
        "challenge": challenge.to_string(),
        "proof": stranger.proof(Action::Session, ORIGIN, challenge),
    });

    let (status, body) = call(&app, "POST", "/v1/sessions", Some(body), None).await;

    assert_eq!(
        (status, code(&body)),
        (StatusCode::UNAUTHORIZED, "invalid_proof")
    );
}

#[tokio::test]
async fn malformed_requests_are_invalid() {
    let (app, _) = app(false).await;
    let mut extra = Client::new(1, 11).request("create");
    extra["extra"] = json!(1);

    for body in [extra, json!({"action": "create"}), json!([1, 2])] {
        let (status, body) = call(&app, "POST", "/v1/challenges", Some(body), None).await;
        assert_eq!(
            (status, code(&body)),
            (StatusCode::BAD_REQUEST, "invalid_request")
        );
    }
    let (status, _) = call(&app, "GET", "/v1/devices?limit=0", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}
