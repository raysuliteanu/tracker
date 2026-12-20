//! File locks that keep one sync at a time per store, and one daemon, with its
//! PID for `tracker daemon stop`.

use std::{
    fs::{File, OpenOptions},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

use rustix::fs::{FlockOperation, flock};

use crate::SyncError;

/// Held while a sync engine runs. The daemon, `sync now`, `sync repair` and
/// the fallback worker all take it, so only one of them syncs a store.
#[derive(Debug)]
pub(crate) struct SyncLock {
    _file: File,
}

impl SyncLock {
    pub fn acquire(store_path: &Path) -> Result<Self, SyncError> {
        let mut path = store_path.as_os_str().to_owned();
        path.push(".sync-lock");
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(path)?;
        // The kernel releases the lock when the file closes, even after a crash.
        flock(&file, FlockOperation::NonBlockingLockExclusive).map_err(|error| {
            if error == rustix::io::Errno::WOULDBLOCK {
                SyncError::Busy
            } else {
                SyncError::Lock(error.into())
            }
        })?;
        Ok(Self { _file: file })
    }
}

/// Held by a running daemon for its whole life: one daemon per store. The
/// lock file doubles as the pidfile, so a stale pid can never look alive.
#[derive(Debug)]
pub struct DaemonLock {
    _file: File,
}

impl DaemonLock {
    /// Takes the lock and records this process's pid, or `None` if another
    /// daemon holds it.
    pub fn acquire(store_path: &Path) -> Result<Option<Self>, SyncError> {
        use std::io::Write as _;

        let mut file = open_lock(store_path, ".daemon-lock")?;
        match flock(&file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => {}
            Err(rustix::io::Errno::WOULDBLOCK) => return Ok(None),
            Err(error) => return Err(SyncError::Lock(error.into())),
        }
        file.set_len(0)?;
        write!(file, "{}", std::process::id())?;
        file.sync_all()?;
        Ok(Some(Self { _file: file }))
    }
}

/// The pid of the daemon running for this store, if one is.
pub fn daemon_pid(store_path: &Path) -> Result<Option<u32>, SyncError> {
    let file = open_lock(store_path, ".daemon-lock")?;
    match flock(&file, FlockOperation::NonBlockingLockShared) {
        // Nobody holds it exclusively, so no daemon runs.
        Ok(()) => Ok(None),
        Err(rustix::io::Errno::WOULDBLOCK) => {
            let mut path = store_path.as_os_str().to_owned();
            path.push(".daemon-lock");
            let text = std::fs::read_to_string(path)?;
            Ok(text.trim().parse().ok())
        }
        Err(error) => Err(SyncError::Lock(error.into())),
    }
}

/// Asks a daemon to stop. Every sync step commits in one transaction, so
/// stopping at any point loses nothing.
pub fn signal_daemon_stop(pid: u32) -> Result<(), SyncError> {
    let pid = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
        .ok_or_else(|| SyncError::Lock(std::io::Error::other("invalid daemon pid")))?;
    rustix::process::kill_process(pid, rustix::process::Signal::TERM)
        .map_err(|error| SyncError::Lock(error.into()))
}

fn open_lock(store_path: &Path, suffix: &str) -> Result<File, SyncError> {
    let mut path = store_path.as_os_str().to_owned();
    path.push(suffix);
    Ok(OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(path)?)
}
