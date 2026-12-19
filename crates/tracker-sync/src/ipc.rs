//! The local socket through which the CLI wakes the daemon after a write
//! (M2-E.2). Each connection carries one line. To `wake <version>` the daemon
//! answers `ok`, or `replace` if its version differs, and then stops so a
//! daemon of the CLI's version can take over (architecture §8.5). To `stop`
//! it answers `ok` and stops once any sync in progress ends. To `version` it
//! answers with its version, without waking; older daemons do not answer.

use std::{
    io::{BufRead as _, BufReader, Write as _},
    os::unix::{
        fs::PermissionsExt as _,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
    },
    time::Duration,
};

/// How long the CLI waits for the daemon's answer. A command never waits
/// longer than this on a stuck daemon.
const ANSWER_TIMEOUT: Duration = Duration::from_millis(200);

/// What waking the daemon did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wake {
    Woken,
    /// The daemon runs another version and is stopping; start a new one.
    Replace,
    /// No daemon answered.
    NotRunning,
}

/// Wakes the daemon listening on `socket`, if one is.
pub fn wake_daemon(socket: &Path, version: &str) -> Wake {
    let Ok(mut stream) = UnixStream::connect(socket) else {
        return Wake::NotRunning;
    };
    let answered = (|| {
        stream.set_read_timeout(Some(ANSWER_TIMEOUT))?;
        stream.set_write_timeout(Some(ANSWER_TIMEOUT))?;
        writeln!(stream, "wake {version}")?;
        let mut answer = String::new();
        BufReader::new(&stream).read_line(&mut answer)?;
        std::io::Result::Ok(answer)
    })();
    match answered.as_deref().map(str::trim) {
        Ok("ok") => Wake::Woken,
        Ok("replace") => Wake::Replace,
        _ => Wake::NotRunning,
    }
}

/// The version of the daemon on `socket`, or `None` if none answers, as a
/// daemon from before this request does not.
pub fn daemon_version(socket: &Path) -> Option<String> {
    let mut stream = UnixStream::connect(socket).ok()?;
    let answered = (|| {
        stream.set_read_timeout(Some(ANSWER_TIMEOUT))?;
        stream.set_write_timeout(Some(ANSWER_TIMEOUT))?;
        writeln!(stream, "version")?;
        let mut answer = String::new();
        BufReader::new(&stream).read_line(&mut answer)?;
        std::io::Result::Ok(answer)
    })();
    let version = answered.ok()?.trim().to_owned();
    (!version.is_empty()).then_some(version)
}

/// Asks the daemon on `socket` to stop once any sync in progress ends.
/// Returns whether a daemon agreed.
pub fn ask_daemon_to_stop(socket: &Path) -> bool {
    let Ok(mut stream) = UnixStream::connect(socket) else {
        return false;
    };
    let answered = (|| {
        stream.set_read_timeout(Some(ANSWER_TIMEOUT))?;
        stream.set_write_timeout(Some(ANSWER_TIMEOUT))?;
        writeln!(stream, "stop")?;
        let mut answer = String::new();
        BufReader::new(&stream).read_line(&mut answer)?;
        std::io::Result::Ok(answer)
    })();
    answered.is_ok_and(|answer| answer.trim() == "ok")
}

/// The daemon's end of the socket. It serves on its own thread for the life
/// of the process, and removes the socket file when dropped.
pub struct IpcServer {
    path: PathBuf,
}

impl IpcServer {
    /// Listens on `path`, which the caller owns because it holds the daemon
    /// lock; a file left there by a crashed daemon is replaced. Each wake is
    /// sent to `wake`; a CLI of another version sets `stop` first.
    pub fn listen(
        path: &Path,
        version: &str,
        wake: Sender<()>,
        stop: Arc<AtomicBool>,
    ) -> std::io::Result<Self> {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let listener = UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        let version = version.to_owned();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                serve(stream, &version, &wake, &stop);
            }
        });
        Ok(Self {
            path: path.to_owned(),
        })
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn serve(mut stream: UnixStream, version: &str, wake: &Sender<()>, stop: &AtomicBool) {
    let _ = stream.set_read_timeout(Some(ANSWER_TIMEOUT));
    let mut line = String::new();
    if BufReader::new(&stream).read_line(&mut line).is_err() {
        return;
    }
    let line = line.trim();
    if line == "version" {
        let _ = writeln!(stream, "{version}");
        return;
    }
    if line == "stop" {
        stop.store(true, Ordering::SeqCst);
        let _ = writeln!(stream, "ok");
        let _ = wake.send(());
        return;
    }
    let Some(theirs) = line.strip_prefix("wake ") else {
        return;
    };
    if theirs == version {
        let _ = writeln!(stream, "ok");
    } else {
        stop.store(true, Ordering::SeqCst);
        let _ = writeln!(stream, "replace");
    }
    let _ = wake.send(());
}
