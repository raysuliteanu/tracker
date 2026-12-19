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

#[test]
fn the_daemon_reports_its_version_without_waking() {
    let home = tempfile::tempdir().expect("home");
    let (sender, wakes) = std::sync::mpsc::channel();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let _server = IpcServer::listen(&socket(&home), "1.2.3+abc1234", sender, Arc::clone(&stop))
        .expect("listen");

    assert_eq!(
        tracker_sync::daemon_version(&socket(&home)).as_deref(),
        Some("1.2.3+abc1234")
    );
    assert!(
        wakes.try_recv().is_err(),
        "asking the version does not wake it"
    );
    assert!(!stop.load(std::sync::atomic::Ordering::SeqCst));
}

#[test]
fn a_daemon_too_old_to_answer_has_no_version() {
    let home = tempfile::tempdir().expect("home");
    // An older daemon reads the line and closes without an answer.
    let listener = std::os::unix::net::UnixListener::bind(socket(&home)).expect("bind");
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut line = String::new();
            let _ = std::io::BufRead::read_line(&mut std::io::BufReader::new(&stream), &mut line);
        }
    });
    assert_eq!(tracker_sync::daemon_version(&socket(&home)), None);
    assert_eq!(
        tracker_sync::daemon_version(&home.path().join("none.sock")),
        None
    );
}
