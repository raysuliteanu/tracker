//! The HTTPS transport (M2-D.13), against a relay on a loopback socket.

#![allow(clippy::expect_used)]
// The test server uses ring, as the transport does.
#![allow(deprecated)]

mod support;

use std::net::{SocketAddr, TcpListener};

use support::{BACKEND, add_project, add_task, origin, phrase, random, secrets, store};
use tracker_server::{Config, SqliteStorage, router};
use tracker_sync::{
    Enroll, HttpTransport, Method, Request, Transport, TransportError, create_account,
    join_account, sync_once,
};

const NOW: u64 = 1_800_000_000_000;

/// Serves a relay on 127.0.0.1 over plain HTTP until the runtime drops.
fn relay() -> (tokio::runtime::Runtime, SocketAddr) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    let address = runtime.block_on(async {
        let storage = SqliteStorage::open(":memory:").await.expect("storage");
        let app = router(storage, Config::new(origin()))
            .into_make_service_with_connect_info::<SocketAddr>();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let address = listener.local_addr().expect("address");
        tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
        address
    });
    (runtime, address)
}

fn info() -> Request<'static> {
    Request {
        method: Method::Get,
        path: "/v1/info".to_owned(),
        body: None,
        token: None,
    }
}

#[test]
fn two_devices_sync_over_http_to_a_loopback_relay() {
    let (_runtime, address) = relay();
    let transport = HttpTransport::new(&format!("http://{address}")).expect("loopback is allowed");
    let phrase = phrase(1);

    let first_home = tempfile::tempdir().expect("home");
    let mut first = store(first_home.path());
    add_project(&mut first, [1; 16], "Inbox");
    add_task(&mut first, [1; 16], "over the wire");
    let file = secrets(first_home.path());
    let enroll = Enroll {
        relay: origin(),
        phrase: &phrase,
        invite_code: None,
        secrets: &file,
        backend: BACKEND,
    };
    create_account(&mut first, &transport, &mut random(), enroll).expect("create");
    sync_once(&mut first, &transport, &file, &mut random(), NOW, None).expect("first sync");

    let second_home = tempfile::tempdir().expect("home");
    let mut second = store(second_home.path());
    let second_file = secrets(second_home.path());
    let enroll = Enroll {
        relay: origin(),
        phrase: &phrase,
        invite_code: None,
        secrets: &second_file,
        backend: BACKEND,
    };
    join_account(&mut second, &transport, &mut random(), enroll).expect("join");
    sync_once(
        &mut second,
        &transport,
        &second_file,
        &mut random(),
        NOW,
        None,
    )
    .expect("second sync");

    assert_eq!(
        second.load_summary().expect("view").tasks,
        first.load_summary().expect("view").tasks
    );
}

#[test]
fn plain_http_is_refused_except_to_loopback() {
    for allowed in [
        "https://relay.example",
        "https://relay.example:8443",
        "http://127.0.0.1:1",
        "http://localhost:1",
        "http://[::1]:1",
    ] {
        assert!(HttpTransport::new(allowed).is_ok(), "{allowed}");
    }
    for refused in [
        "http://relay.example",
        "http://10.0.0.1:80",
        "ftp://relay.example",
        "relay.example",
        "https://relay.example/path",
    ] {
        assert!(HttpTransport::new(refused).is_err(), "{refused}");
    }
}

#[test]
fn a_refused_connection_is_offline() {
    let port = TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("address")
        .port();
    let transport = HttpTransport::new(&format!("http://127.0.0.1:{port}")).expect("transport");

    let result = transport.send(info());

    assert!(
        matches!(result, Err(TransportError::Offline(_))),
        "{result:?}"
    );
}

#[test]
fn a_certificate_from_an_unknown_authority_is_refused() {
    let certificate =
        rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).expect("certificate");
    let config = rustls::ServerConfig::builder_with_provider(std::sync::Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .expect("versions")
    .with_no_client_auth()
    .with_single_cert(
        vec![certificate.cert.der().clone()],
        rustls::pki_types::PrivateKeyDer::Pkcs8(certificate.signing_key.serialize_der().into()),
    )
    .expect("server config");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("address").port();
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().expect("accept");
        let mut connection =
            rustls::ServerConnection::new(std::sync::Arc::new(config)).expect("connection");
        // The client aborts the handshake; the error here is expected.
        let _ = connection.complete_io(&mut socket);
    });
    let transport = HttpTransport::new(&format!("https://localhost:{port}")).expect("transport");

    let result = transport.send(info());

    assert!(
        matches!(result, Err(TransportError::Connection(_))),
        "{result:?}"
    );
    server.join().expect("server");
}

#[test]
fn a_delete_reaches_the_relay_as_a_delete() {
    let (_runtime, address) = relay();
    let transport = HttpTransport::new(&format!("http://{address}")).expect("loopback is allowed");
    let path = format!("/v1/mailbox/{}", "A".repeat(43));
    let send = |method| {
        transport
            .send(Request {
                method,
                path: path.clone(),
                body: None,
                token: None,
            })
            .expect("an answer")
            .status
    };

    let deleted = send(Method::Delete);
    let fetched = send(Method::Get);

    assert_eq!(fetched, 405, "the route serves only DELETE");
    assert_ne!(deleted, 405, "{deleted}");
    assert_eq!(deleted, 401, "a DELETE without a session");
}
