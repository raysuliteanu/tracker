//! The CLI wakes the daemon through a local socket, and a daemon of another
//! version is replaced (M2-E.2).

#![allow(clippy::expect_used)]

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

use tracker_sync::{IpcServer, Wake, wake_daemon};

fn socket(home: &tempfile::TempDir) -> std::path::PathBuf {
    home.path().join("tracker.sqlite3.daemon.sock")
}

#[test]
fn a_wake_reaches_the_daemon() {
    let home = tempfile::tempdir().expect("home");
    let (sender, receiver) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let _server =
        IpcServer::listen(&socket(&home), "1.0.0", sender, Arc::clone(&stop)).expect("listen");

    assert_eq!(wake_daemon(&socket(&home), "1.0.0"), Wake::Woken);

    receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("the daemon is woken");
    assert!(!stop.load(Ordering::SeqCst));
}

#[test]
fn a_daemon_of_another_version_stops_so_it_can_be_replaced() {
    let home = tempfile::tempdir().expect("home");
    let (sender, receiver) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let _server =
        IpcServer::listen(&socket(&home), "1.0.0", sender, Arc::clone(&stop)).expect("listen");

    assert_eq!(wake_daemon(&socket(&home), "1.1.0"), Wake::Replace);

    receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("the loop is woken to stop");
    assert!(stop.load(Ordering::SeqCst));
}

#[test]
fn no_daemon_is_not_an_error() {
    let home = tempfile::tempdir().expect("home");
    assert_eq!(wake_daemon(&socket(&home), "1.0.0"), Wake::NotRunning);
    // A socket file left by a daemon that crashed: nobody listens on it.
    drop(std::os::unix::net::UnixListener::bind(socket(&home)).expect("bind"));
    assert!(socket(&home).exists());
    assert_eq!(wake_daemon(&socket(&home), "1.0.0"), Wake::NotRunning);
}

#[test]
fn a_stop_request_stops_the_daemon_loop() {
    let home = tempfile::tempdir().expect("home");
    let (sender, receiver) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let _server =
        IpcServer::listen(&socket(&home), "1.0.0", sender, Arc::clone(&stop)).expect("listen");

    assert!(tracker_sync::ask_daemon_to_stop(&socket(&home)));

    receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("the loop is woken to stop");
    assert!(stop.load(Ordering::SeqCst));
    assert!(
        !tracker_sync::ask_daemon_to_stop(&home.path().join("none.sock")),
        "nobody to ask"
    );
}
