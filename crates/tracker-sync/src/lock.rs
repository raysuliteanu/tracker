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
