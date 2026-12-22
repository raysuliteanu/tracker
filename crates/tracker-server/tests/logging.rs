//! The relay's logs on stderr (TRK-138): a startup line, one line per request
//! with an ID that the response returns, reasons for refusals, shortened
//! metadata by default, and no secrets.

#![allow(clippy::expect_used)]

use std::{
    io::{BufRead as _, BufReader, Read as _, Write as _},
    net::TcpStream,
    process::{Child, Command, Stdio},
};

mod support;

use serde_json::{Value, json};
use support::client::{Client, b64};
use tracker_proto::{Action, Challenge, DeviceId, Proof, SessionRequest};

struct Relay {
    child: Child,
    address: String,
    lines: Vec<String>,
    stderr: BufReader<std::process::ChildStderr>,
    _home: tempfile::TempDir,
}

impl Relay {
    fn start(vars: &[(&str, &str)]) -> Self {
        let home = tempfile::tempdir().expect("home");
        let mut child = Command::new(env!("CARGO_BIN_EXE_tracker-server"))
            .env_clear()
            .env("TRACKER_SERVER_ORIGIN", "https://relay.test")
            .env("TRACKER_SERVER_ADDRESS", "127.0.0.1:0")
            .env("TRACKER_SERVER_DATABASE", home.path().join("relay.sqlite3"))
            .envs(vars.iter().copied())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("tracker-server should start");
        let mut stderr = BufReader::new(child.stderr.take().expect("stderr"));
        let mut lines = Vec::new();
        let address = loop {
            let mut line = String::new();
            assert!(
                stderr.read_line(&mut line).expect("read") > 0,
                "exited: {lines:?}"
            );
            let found = regex_address(&line);
            lines.push(line);
            if let Some(address) = found {
                break address;
            }
        };
        Self {
            child,
            address,
            lines,
            stderr,
            _home: home,
        }
    }

    /// Sends one request and returns the status line, headers and body.
    fn send(&self, method: &str, path: &str, body: &str, headers: &str) -> String {
        let mut stream = TcpStream::connect(&self.address).expect("connect");
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: relay.test\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{headers}\r\n{body}",
            body.len()
        )
        .expect("write");
        let mut response = String::new();
        stream.read_to_string(&mut response).expect("read");
        response
    }

    /// Stops the relay and returns everything it logged.
    fn logs(mut self) -> String {
        self.child.kill().expect("kill");
        let mut rest = String::new();
        let _ = self.stderr.read_to_string(&mut rest);
        let _ = self.child.wait();
        self.lines.concat() + &rest
    }
}

/// The listening address from the startup line, in text or JSON.
fn regex_address(line: &str) -> Option<String> {
    if !line.contains("tracker-server listening") {
        return None;
    }
    let start = line.find("127.0.0.1:")?;
    let rest = &line[start..];
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ':'))
        .unwrap_or(rest.len());
    Some(rest[..end].to_owned())
}

fn request_id(response: &str) -> String {
    response
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("x-request-id: ")
                .map(str::to_owned)
        })
        .expect("x-request-id header")
        .trim()
        .to_owned()
}

fn unknown_challenge_session() -> String {
    serde_json::to_string(&SessionRequest {
        challenge: Challenge::from_bytes([7; 32]),
        proof: Proof::from_bytes([0; 64]),
    })
    .expect("json")
}

#[test]
fn requests_are_logged_with_their_id_reason_and_short_metadata() {
    let relay = Relay::start(&[]);
    let info = relay.send("GET", "/v1/info", "", "");
    assert!(info.starts_with("HTTP/1.1 200"), "{info}");
    let info_id = request_id(&info);
    let refused = relay.send(
        "POST",
        "/v1/sessions",
        &unknown_challenge_session(),
        "Authorization: Bearer c2VjcmV0LXRva2Vu\r\n",
    );
    assert!(refused.starts_with("HTTP/1.1 401"), "{refused}");
    let refused_id = request_id(&refused);
    let missing = relay.send("GET", "/v1/nothing", "", "");
    assert!(missing.starts_with("HTTP/1.1 404"), "{missing}");
    let logs = relay.logs();

    for expected in [
        "tracker-server listening",
        "origin=https://relay.test",
        "database=sqlite ",
        "log_detail=Short",
    ] {
        assert!(
            logs.contains(expected),
            "startup: {expected} missing from\n{logs}"
        );
    }
    let line = |id: &str| {
        logs.lines()
            .find(|line| line.contains(id) && line.contains(" request "))
            .unwrap_or_else(|| panic!("no request line for {id} in\n{logs}"))
            .to_owned()
    };
    let info_line = line(&info_id);
    for expected in [
        "method=GET",
        "route=\"/v1/info\"",
        "status=200",
        "client=\"127.0.0.0/24\"",
    ] {
        assert!(info_line.contains(expected), "{expected}: {info_line}");
    }
    let refused_line = line(&refused_id);
    for expected in [
        "status=401",
        "code=\"invalid_proof\"",
        "challenge unknown, used or expired",
    ] {
        assert!(
            refused_line.contains(expected),
            "{expected}: {refused_line}"
        );
    }
    assert!(
        logs.contains("route=\"unmatched\"") && logs.contains("status=404"),
        "{logs}"
    );
    assert!(
        !logs.contains("c2VjcmV0LXRva2Vu"),
        "the bearer token is never logged"
    );
    assert!(
        !logs.contains("127.0.0.1\""),
        "the client address is truncated"
    );
}

#[test]
fn json_logs_and_full_detail_for_an_investigation() {
    let relay = Relay::start(&[
        ("TRACKER_SERVER_LOG_FORMAT", "json"),
        ("TRACKER_SERVER_LOG_DETAIL", "full"),
    ]);
    let info = relay.send("GET", "/v1/info", "", "");
    let id = request_id(&info);
    let logs = relay.logs();
    let lines: Vec<serde_json::Value> = logs
        .lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|_| panic!("not JSON: {line}")))
        .collect();
    let request = lines
        .iter()
        .find(|line| line["span"]["id"] == id.as_str())
        .unwrap_or_else(|| panic!("no request line for {id} in\n{logs}"));
    assert_eq!(request["fields"]["status"], 200);
    assert_eq!(
        request["fields"]["client"], "127.0.0.1",
        "full detail keeps the address"
    );
}

#[test]
fn bad_log_settings_are_refused() {
    for (name, value) in [
        ("TRACKER_SERVER_LOG_FORMAT", "xml"),
        ("TRACKER_SERVER_LOG_DETAIL", "everything"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_tracker-server"))
            .env_clear()
            .env("TRACKER_SERVER_ORIGIN", "https://relay.test")
            .env(name, value)
            .output()
            .expect("run");
        assert_eq!(output.status.code(), Some(2), "{name}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(name),
            "{name}"
        );
    }
}

const ORIGIN: &str = "https://relay.test";

/// The JSON body of a raw response.
fn body(response: &str) -> Value {
    let (_, body) = response.split_once("\r\n\r\n").expect("a body");
    serde_json::from_str(body).unwrap_or_else(|_| panic!("not JSON: {response}"))
}

impl Relay {
    /// Creates the client's account and returns a session token.
    fn enroll(&self, client: &Client) -> String {
        let challenge = |action: &str| -> Challenge {
            let response = self.send(
                "POST",
                "/v1/challenges",
                &client.request(action).to_string(),
                "",
            );
            body(&response)["challenge"]
                .as_str()
                .expect("challenge")
                .parse()
                .expect("challenge bytes")
        };
        let created = challenge("create");
        let create = json!({
            "challenge": created.to_string(),
            "proof": client.proof(Action::Create, ORIGIN, created),
            "account_key": b64(&client.account_key()),
            "certificate": client.certificate(),
        });
        let response = self.send("POST", "/v1/accounts", &create.to_string(), "");
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        let session = challenge("session");
        let request = json!({
            "challenge": session.to_string(),
            "proof": client.proof(Action::Session, ORIGIN, session),
        });
        let response = self.send("POST", "/v1/sessions", &request.to_string(), "");
        body(&response)["token"].as_str().expect("token").to_owned()
    }
}

/// The first `bytes` of the client's account ID, in hexadecimal as logged.
fn hex(client: &Client, bytes: usize) -> String {
    client.account_id().as_bytes()[..bytes]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[test]
fn sharing_refusals_name_the_bearer_and_never_the_other_account() {
    let relay = Relay::start(&[]);
    let alice = Client::new(1, 11);
    let bob = Client::new(2, 21);
    let alices = relay.enroll(&alice);
    let bobs = relay.enroll(&bob);
    let bearer = |token: &str| format!("Authorization: Bearer {token}\r\n");

    let mut foreign = bob.bundle(1, &[(1, 1, 1216)]);
    foreign.device = alice.device_record();
    alice.sign(&mut foreign);
    let wrong_account = relay.send(
        "PUT",
        "/v1/keys",
        &json!(foreign).to_string(),
        &bearer(&alices),
    );
    assert!(wrong_account.starts_with("HTTP/1.1 400"), "{wrong_account}");
    let device = format!(
        "/v1/accounts/{}/devices/{}",
        alice.account_id(),
        DeviceId::from_bytes([11; 16])
    );
    let hidden = relay.send("GET", &device, "", &bearer(&bobs));
    assert!(hidden.starts_with("HTTP/1.1 404"), "{hidden}");
    let keys = format!("/v1/accounts/{}/keys", alice.account_id());
    let missing = relay.send("GET", &keys, "", &bearer(&bobs));
    assert!(missing.starts_with("HTTP/1.1 404"), "{missing}");
    let (wrong_account, hidden, missing) = (
        request_id(&wrong_account),
        request_id(&hidden),
        request_id(&missing),
    );
    let logs = relay.logs();
    let line = |id: &str| {
        logs.lines()
            .find(|line| line.contains(id) && line.contains(" request "))
            .unwrap_or_else(|| panic!("no request line for {id} in\n{logs}"))
            .to_owned()
    };

    let refused = line(&wrong_account);
    for expected in [
        "status=400",
        "code=\"invalid_request\"",
        "key bundle names another account",
        &format!("account=\"{}\"", hex(&alice, 4)),
        "route=\"/v1/keys\"",
    ] {
        assert!(refused.contains(expected), "{expected}: {refused}");
    }
    let hidden = line(&hidden);
    for expected in [
        "status=404",
        "account is neither the bearer's nor a co-member's",
        &format!("account=\"{}\"", hex(&bob, 4)),
        "route=\"/v1/accounts/{account}/devices/{device}\"",
    ] {
        assert!(hidden.contains(expected), "{expected}: {hidden}");
    }
    let missing = line(&missing);
    assert!(
        missing.contains("route=\"/v1/accounts/{account}/keys\""),
        "{missing}"
    );
    for line in logs.lines() {
        assert!(
            !(line.contains(&hex(&alice, 4)) && line.contains(&hex(&bob, 4))),
            "a line names both accounts: {line}"
        );
        assert!(
            !line.contains(&hex(&alice, 32)) && !line.contains(&alice.account_id().to_string()),
            "a full account ID: {line}"
        );
    }
}

#[test]
fn roster_lines_name_the_bearer_and_never_both_owner_and_member() {
    let relay = Relay::start(&[]);
    let alice = Client::new(1, 11);
    let bob = Client::new(2, 21);
    let carol = Client::new(3, 31);
    let alices = relay.enroll(&alice);
    let bobs = relay.enroll(&bob);
    let carols = relay.enroll(&carol);
    let bearer = |token: &str| format!("Authorization: Bearer {token}\r\n");
    let stream = tracker_proto::StreamId::from_bytes([200; 32]);
    let roster = format!(
        "/v1/accounts/{}/streams/{stream}/roster",
        alice.account_id()
    );
    let post = |token: &str, entry: &tracker_proto::RosterEntry, if_head: &str| {
        let body = json!({ "entry": entry, "if_head": if_head }).to_string();
        relay.send("POST", &roster, &body, &bearer(token))
    };

    let first = alice.roster_entry(
        stream,
        1,
        tracker_proto::RosterHash::ZERO,
        &alice.owner_record(1, 1),
    );
    let second = alice.roster_entry(
        stream,
        2,
        first.chain_hash().expect("version 1"),
        &bob.member_record(2, 1),
    );
    for (entry, head) in [(&first, "0"), (&second, "1")] {
        let response = post(&alices, entry, head);
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    }
    let read = relay.send("GET", &format!("{roster}?after=0"), "", &bearer(&bobs));
    assert!(read.starts_with("HTTP/1.1 200"), "{read}");
    let shared = format!(
        "/v1/accounts/{}/streams/{stream}?after=0",
        alice.account_id()
    );
    let pulled = relay.send("GET", &shared, "", &bearer(&bobs));
    assert!(pulled.starts_with("HTTP/1.1 404"), "{pulled}");
    let hidden = relay.send("GET", &format!("{roster}?after=0"), "", &bearer(&carols));
    assert!(hidden.starts_with("HTTP/1.1 404"), "{hidden}");
    let mut forged = alice.roster_entry(
        stream,
        3,
        second.chain_hash().expect("version 1"),
        &carol.member_record(3, 1),
    );
    bob.sign_roster(&mut forged);
    let refused = post(&bobs, &forged, "2");
    assert!(refused.starts_with("HTTP/1.1 400"), "{refused}");
    let (hidden, refused) = (request_id(&hidden), request_id(&refused));
    let logs = relay.logs();
    let line = |id: &str| {
        logs.lines()
            .find(|line| line.contains(id) && line.contains(" request "))
            .unwrap_or_else(|| panic!("no request line for {id} in\n{logs}"))
            .to_owned()
    };

    let hidden = line(&hidden);
    for expected in [
        "status=404",
        "no roster for the stream lists the bearer",
        &format!("account=\"{}\"", hex(&carol, 4)),
        "route=\"/v1/accounts/{account}/streams/{stream}/roster\"",
    ] {
        assert!(hidden.contains(expected), "{expected}: {hidden}");
    }
    let refused = line(&refused);
    for expected in [
        "status=400",
        "roster entry is not signed by an enrolled device of the owner",
        &format!("account=\"{}\"", hex(&bob, 4)),
    ] {
        assert!(refused.contains(expected), "{expected}: {refused}");
    }
    assert!(
        logs.contains("route=\"/v1/accounts/{account}/streams/{stream}\""),
        "{logs}"
    );
    for line in logs.lines() {
        for (owner, member) in [(&alice, &bob), (&alice, &carol)] {
            assert!(
                !(line.contains(&hex(owner, 4)) && line.contains(&hex(member, 4))),
                "a line names both an owner and a member: {line}"
            );
        }
        for client in [&alice, &bob, &carol] {
            assert!(
                !line.contains(&hex(client, 32))
                    && !line.contains(&client.account_id().to_string()),
                "a full account ID: {line}"
            );
        }
    }
}

#[test]
fn mailbox_lines_name_the_bearer_and_never_both_sender_and_recipient() {
    let relay = Relay::start(&[]);
    let alice = Client::new(1, 11);
    let bob = Client::new(2, 21);
    let carol = Client::new(3, 31);
    let alices = relay.enroll(&alice);
    let bobs = relay.enroll(&bob);
    let carols = relay.enroll(&carol);
    let bearer = |token: &str| format!("Authorization: Bearer {token}\r\n");
    let stream = tracker_proto::StreamId::from_bytes([200; 32]);
    let first = alice.roster_entry(
        stream,
        1,
        tracker_proto::RosterHash::ZERO,
        &alice.owner_record(1, 1),
    );
    let second = alice.roster_entry(
        stream,
        2,
        first.chain_hash().expect("version 1"),
        &bob.member_record(2, 1),
    );
    let roster = format!(
        "/v1/accounts/{}/streams/{stream}/roster",
        alice.account_id()
    );
    for (entry, head) in [(&first, "0"), (&second, "1")] {
        let body = json!({ "entry": entry, "if_head": head }).to_string();
        let response = relay.send("POST", &roster, &body, &bearer(&alices));
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    }
    let mailbox = format!("/v1/accounts/{}/mailbox", bob.account_id());
    let invitation = json!(alice.invitation(bob.account_id(), stream, 7)).to_string();
    let posted = relay.send("POST", &mailbox, &invitation, &bearer(&alices));
    assert!(posted.starts_with("HTTP/1.1 200"), "{posted}");
    let strangers = json!(carol.invitation(bob.account_id(), stream, 8)).to_string();
    let hidden = relay.send("POST", &mailbox, &strangers, &bearer(&carols));
    assert!(hidden.starts_with("HTTP/1.1 404"), "{hidden}");
    let listed = relay.send("GET", "/v1/mailbox", "", &bearer(&bobs));
    assert!(listed.starts_with("HTTP/1.1 200"), "{listed}");
    let id = tracker_proto::InvitationId::from_bytes([7; 32]);
    let deleted = relay.send("DELETE", &format!("/v1/mailbox/{id}"), "", &bearer(&bobs));
    assert!(deleted.starts_with("HTTP/1.1 200"), "{deleted}");
    let (posted, hidden, deleted) = (
        request_id(&posted),
        request_id(&hidden),
        request_id(&deleted),
    );
    let logs = relay.logs();
    let line = |id: &str| {
        logs.lines()
            .find(|line| line.contains(id) && line.contains(" request "))
            .unwrap_or_else(|| panic!("no request line for {id} in\n{logs}"))
            .to_owned()
    };

    let posted = line(&posted);
    for expected in [
        "status=200",
        &format!("account=\"{}\"", hex(&alice, 4)),
        "route=\"/v1/accounts/{account}/mailbox\"",
    ] {
        assert!(posted.contains(expected), "{expected}: {posted}");
    }
    let hidden = line(&hidden);
    for expected in [
        "status=404",
        "no roster of the bearer for the stream lists the recipient",
        &format!("account=\"{}\"", hex(&carol, 4)),
    ] {
        assert!(hidden.contains(expected), "{expected}: {hidden}");
    }
    let deleted = line(&deleted);
    for expected in [
        "route=\"/v1/mailbox/{id}\"",
        &format!("account=\"{}\"", hex(&bob, 4)),
    ] {
        assert!(deleted.contains(expected), "{expected}: {deleted}");
    }
    for line in logs.lines() {
        for (one, other) in [(&alice, &bob), (&carol, &bob), (&alice, &carol)] {
            assert!(
                !(line.contains(&hex(one, 4)) && line.contains(&hex(other, 4))),
                "a line names two accounts: {line}"
            );
        }
        assert!(!line.contains(&id.to_string()), "an invitation ID: {line}");
    }
}
