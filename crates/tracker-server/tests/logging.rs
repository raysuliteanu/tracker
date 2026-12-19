//! The relay's logs on stderr (TRK-138): a startup line, one line per request
//! with an ID that the response returns, reasons for refusals, shortened
//! metadata by default, and no secrets.

#![allow(clippy::expect_used)]

use std::{
    io::{BufRead as _, BufReader, Read as _, Write as _},
    net::TcpStream,
    process::{Child, Command, Stdio},
};

use tracker_proto::{Challenge, Proof, SessionRequest};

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
