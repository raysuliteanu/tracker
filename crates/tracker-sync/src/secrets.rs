//! Storage for the device's own secrets (docs/sync-encryption.md, "Local
//! secret handling"). The daemon reads them unattended, so every backend must
//! work without a person present.

use std::{
    fmt,
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::PathBuf,
    str::FromStr,
    sync::atomic::{AtomicU64, Ordering},
};

use thiserror::Error;
use tracker_crypto::{DeviceSigningKey, KeyringKey, OpIdKey};
use zeroize::Zeroizing;

/// The secrets a device keeps: never the phrase, its entropy or the root.
#[derive(Debug)]
pub struct DeviceSecrets {
    pub device: DeviceSigningKey,
    pub keyring_key: KeyringKey,
    pub op_id_key: OpIdKey,
}

const FORMAT_VERSION: u8 = 1;
const ENCODED_LENGTH: usize = 1 + 3 * 32;

impl DeviceSecrets {
    fn encode(&self) -> Zeroizing<Vec<u8>> {
        let mut bytes = Zeroizing::new(Vec::with_capacity(ENCODED_LENGTH));
        bytes.push(FORMAT_VERSION);
        bytes.extend_from_slice(self.device.seed());
        bytes.extend_from_slice(self.keyring_key.expose());
        bytes.extend_from_slice(self.op_id_key.expose());
        bytes
    }

    fn decode(bytes: &[u8]) -> Result<Self, SecretStoreError> {
        if bytes.len() != ENCODED_LENGTH || bytes[0] != FORMAT_VERSION {
            return Err(SecretStoreError::Corrupt);
        }
        let key = |at: usize| -> Zeroizing<[u8; 32]> {
            let mut key = Zeroizing::new([0; 32]);
            key.copy_from_slice(&bytes[at..at + 32]);
            key
        };
        Ok(Self {
            device: DeviceSigningKey::from_seed(*key(1)),
            keyring_key: KeyringKey::from_bytes(*key(33)),
            op_id_key: OpIdKey::from_bytes(*key(65)),
        })
    }
}

/// Where a store keeps its device secrets. It is chosen at enrollment and
/// recorded, and never changes silently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretBackend {
    /// macOS Keychain or the Linux Secret Service.
    Os,
    /// An owner-only file, for hosts without a credential service.
    File,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("unknown secret backend; use os or file")]
pub struct UnknownBackend;

impl SecretBackend {
    /// The backend a new enrollment uses unless the user chooses one. On macOS
    /// the Keychain prompts after every rebuild of the binary, which blocks the
    /// unattended daemon, so the file is the default there (ADR 0008).
    pub const fn platform_default() -> Self {
        if cfg!(target_os = "macos") {
            Self::File
        } else {
            Self::Os
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Os => "os",
            Self::File => "file",
        }
    }
}

impl FromStr for SecretBackend {
    type Err = UnknownBackend;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "os" => Ok(Self::Os),
            "file" => Ok(Self::File),
            _ => Err(UnknownBackend),
        }
    }
}

/// Messages never contain secret bytes.
#[derive(Debug, Error)]
pub enum SecretStoreError {
    /// Different secrets are stored already. They are never replaced, so two
    /// enrollments cannot overwrite each other.
    #[error("different device keys are already stored")]
    AlreadyExists,
    #[error("the stored device keys are damaged")]
    Corrupt,
    #[error("refusing to use {0}")]
    Insecure(String),
    /// A locked or failing credential store is an error, never a reason to use
    /// another backend.
    #[error("the credential store is unavailable: {0}")]
    Unavailable(String),
    #[error("could not use the key file: {0}")]
    Io(#[from] io::Error),
}

pub trait SecretStore {
    /// Stores secrets unless different ones are stored already.
    fn save(&self, secrets: &DeviceSecrets) -> Result<(), SecretStoreError>;

    fn load(&self) -> Result<Option<DeviceSecrets>, SecretStoreError>;

    /// Replaces the stored `old` secrets with `new` in one step, so that one
    /// of the two is always stored, as when a removed device joins again
    /// with a new device key. If `new` is stored already, nothing changes;
    /// any other secrets are never replaced.
    fn replace(&self, old: &DeviceSecrets, new: &DeviceSecrets) -> Result<(), SecretStoreError>;

    /// Removes the secrets. Removing missing secrets is not an error.
    fn delete(&self) -> Result<(), SecretStoreError>;
}

/// Keeps secrets in `<directory>/<name>.key`. The directory and file must be
/// owned by this user and closed to everyone else, and neither may be a
/// symbolic link.
#[derive(Debug, Clone)]
pub struct FileSecretStore {
    directory: PathBuf,
    name: String,
}

impl FileSecretStore {
    pub fn new(directory: impl Into<PathBuf>, name: &str) -> Self {
        Self {
            directory: directory.into(),
            name: name.to_owned(),
        }
    }

    fn path(&self) -> PathBuf {
        self.directory.join(format!("{}.key", self.name))
    }

    /// Returns whether the directory exists, after checking it is safe.
    fn check_directory(&self, create: bool) -> Result<bool, SecretStoreError> {
        match fs::symlink_metadata(&self.directory) {
            Ok(metadata) => {
                if !metadata.file_type().is_dir() {
                    return Err(self.insecure(&self.directory, "it is not a directory"));
                }
                check_owner_only(&metadata)
                    .map_err(|problem| self.insecure(&self.directory, problem))?;
                Ok(true)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound && create => {
                if let Some(parent) = self.directory.parent() {
                    fs::create_dir_all(parent)?;
                }
                match DirBuilder::new().mode(0o700).create(&self.directory) {
                    Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error.into()),
                    // Another process may have created it first; check theirs.
                    _ => self.check_directory(false),
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    fn read(&self) -> Result<Option<Zeroizing<Vec<u8>>>, SecretStoreError> {
        if !self.check_directory(false)? {
            return Ok(None);
        }
        let path = self.path();
        let mut file = match OpenOptions::new()
            .read(true)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
            .open(&path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) if error.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) => {
                return Err(self.insecure(&path, "it is a symbolic link"));
            }
            Err(error) => return Err(error.into()),
        };
        let metadata = file.metadata()?;
        if !metadata.file_type().is_file() {
            return Err(self.insecure(&path, "it is not a regular file"));
        }
        check_owner_only(&metadata).map_err(|problem| self.insecure(&path, problem))?;
        let mut bytes = Zeroizing::new(Vec::with_capacity(ENCODED_LENGTH));
        file.read_to_end(&mut bytes)?;
        Ok(Some(bytes))
    }

    fn insecure(&self, path: &std::path::Path, problem: &str) -> SecretStoreError {
        SecretStoreError::Insecure(format!("{}: {problem}", path.display()))
    }
}

impl SecretStore for FileSecretStore {
    fn save(&self, secrets: &DeviceSecrets) -> Result<(), SecretStoreError> {
        self.check_directory(true)?;
        let encoded = secrets.encode();
        if let Some(stored) = self.read()? {
            return same_or_exists(&stored, &encoded);
        }
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let temporary = self.directory.join(format!(
            ".{}.{}.{}.tmp",
            self.name,
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let written = write_new(&temporary, &encoded);
        // A hard link never replaces an existing file, so the first complete
        // file wins and later ones see it.
        let linked = written.and_then(|()| fs::hard_link(&temporary, self.path()));
        let _ = fs::remove_file(&temporary);
        match linked {
            Ok(()) => {
                File::open(&self.directory)?.sync_all()?;
                Ok(())
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let stored = self.read()?.ok_or(SecretStoreError::Corrupt)?;
                same_or_exists(&stored, &encoded)
            }
            Err(error) => Err(error.into()),
        }
    }

    fn load(&self) -> Result<Option<DeviceSecrets>, SecretStoreError> {
        self.read()?
            .map(|bytes| DeviceSecrets::decode(&bytes))
            .transpose()
    }

    fn replace(&self, old: &DeviceSecrets, new: &DeviceSecrets) -> Result<(), SecretStoreError> {
        let encoded = new.encode();
        match self.read()? {
            Some(stored) if *stored == *encoded => return Ok(()),
            Some(stored) if *stored == *old.encode() => {}
            _ => return Err(SecretStoreError::AlreadyExists),
        }
        let temporary =
            self.directory
                .join(format!(".{}.{}.replace.tmp", self.name, std::process::id()));
        // One left by a replacement that stopped is never the stored file.
        let _ = fs::remove_file(&temporary);
        let written = write_new(&temporary, &encoded);
        // A rename replaces the file in one step.
        let renamed = written.and_then(|()| fs::rename(&temporary, self.path()));
        if renamed.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        renamed?;
        File::open(&self.directory)?.sync_all()?;
        Ok(())
    }

    fn delete(&self) -> Result<(), SecretStoreError> {
        if !self.check_directory(false)? {
            return Ok(());
        }
        match fs::remove_file(self.path()) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }
}

fn write_new(path: &std::path::Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn check_owner_only(metadata: &fs::Metadata) -> Result<(), &'static str> {
    if metadata.uid() != rustix::process::geteuid().as_raw() {
        return Err("it belongs to another user");
    }
    if metadata.mode() & 0o077 != 0 {
        return Err("other users can access it");
    }
    Ok(())
}

fn same_or_exists(stored: &[u8], new: &[u8]) -> Result<(), SecretStoreError> {
    if stored == new {
        Ok(())
    } else {
        Err(SecretStoreError::AlreadyExists)
    }
}

/// The macOS Keychain or the Linux Secret Service, under the service name
/// `tracker` and an entry name per store.
#[derive(Debug, Clone)]
pub struct OsSecretStore {
    name: String,
}

impl OsSecretStore {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
        }
    }
}

impl SecretStore for OsSecretStore {
    fn save(&self, secrets: &DeviceSecrets) -> Result<(), SecretStoreError> {
        let encoded = secrets.encode();
        // Neither store can add an entry only if it is missing, so callers
        // must hold the store's sync lock while enrolling.
        if let Some(stored) = os::get(&self.name)? {
            return same_or_exists(&stored, &encoded);
        }
        os::set(&self.name, &encoded)
    }

    fn load(&self) -> Result<Option<DeviceSecrets>, SecretStoreError> {
        os::get(&self.name)?
            .map(|bytes| DeviceSecrets::decode(&bytes))
            .transpose()
    }

    fn replace(&self, old: &DeviceSecrets, new: &DeviceSecrets) -> Result<(), SecretStoreError> {
        let encoded = new.encode();
        // As for `save`, callers hold the store's sync lock.
        match os::get(&self.name)? {
            Some(stored) if *stored == *encoded => Ok(()),
            Some(stored) if *stored == *old.encode() => os::replace(&self.name, &encoded),
            _ => Err(SecretStoreError::AlreadyExists),
        }
    }

    fn delete(&self) -> Result<(), SecretStoreError> {
        os::delete(&self.name)
    }
}

impl fmt::Display for SecretBackend {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

const SERVICE: &str = "tracker";

fn unavailable(error: impl fmt::Display) -> SecretStoreError {
    SecretStoreError::Unavailable(error.to_string())
}

#[cfg(target_os = "macos")]
mod os {
    use security_framework::passwords::{
        delete_generic_password, get_generic_password, set_generic_password,
    };
    use zeroize::Zeroizing;

    use super::{SERVICE, SecretStoreError, unavailable};

    /// `errSecItemNotFound`.
    const NOT_FOUND: i32 = -25300;

    pub(super) fn get(name: &str) -> Result<Option<Zeroizing<Vec<u8>>>, SecretStoreError> {
        match get_generic_password(SERVICE, name) {
            Ok(bytes) => Ok(Some(Zeroizing::new(bytes))),
            Err(error) if error.code() == NOT_FOUND => Ok(None),
            Err(error) => Err(unavailable(error)),
        }
    }

    pub(super) fn set(name: &str, bytes: &[u8]) -> Result<(), SecretStoreError> {
        set_generic_password(SERVICE, name, bytes).map_err(unavailable)
    }

    /// Updates the item in place.
    pub(super) fn replace(name: &str, bytes: &[u8]) -> Result<(), SecretStoreError> {
        set(name, bytes)
    }

    pub(super) fn delete(name: &str) -> Result<(), SecretStoreError> {
        match delete_generic_password(SERVICE, name) {
            Err(error) if error.code() != NOT_FOUND => Err(unavailable(error)),
            _ => Ok(()),
        }
    }
}

#[cfg(target_os = "linux")]
mod os {
    use std::collections::HashMap;

    use secret_service::{
        EncryptionType,
        blocking::{Collection, SecretService},
    };
    use zeroize::Zeroizing;

    use super::{SERVICE, SecretStoreError, unavailable};

    fn attributes(name: &str) -> HashMap<&str, &str> {
        HashMap::from([("application", SERVICE), ("name", name)])
    }

    /// Opens the default collection, which must already be unlocked: the
    /// daemon cannot answer an unlock prompt.
    fn with_collection<T>(
        action: impl FnOnce(&Collection<'_>) -> Result<T, SecretStoreError>,
    ) -> Result<T, SecretStoreError> {
        let service = SecretService::connect(EncryptionType::Dh).map_err(unavailable)?;
        let collection = service.get_default_collection().map_err(unavailable)?;
        if collection.is_locked().map_err(unavailable)? {
            return Err(SecretStoreError::Unavailable(
                "the default keyring is locked".to_owned(),
            ));
        }
        action(&collection)
    }

    pub(super) fn get(name: &str) -> Result<Option<Zeroizing<Vec<u8>>>, SecretStoreError> {
        with_collection(|collection| {
            let items = collection
                .search_items(attributes(name))
                .map_err(unavailable)?;
            items
                .first()
                .map(|item| item.get_secret().map(Zeroizing::new).map_err(unavailable))
                .transpose()
        })
    }

    pub(super) fn set(name: &str, bytes: &[u8]) -> Result<(), SecretStoreError> {
        create(name, bytes, false)
    }

    /// Replaces the item with the same attributes in place.
    pub(super) fn replace(name: &str, bytes: &[u8]) -> Result<(), SecretStoreError> {
        create(name, bytes, true)
    }

    fn create(name: &str, bytes: &[u8], replace: bool) -> Result<(), SecretStoreError> {
        with_collection(|collection| {
            collection
                .create_item(
                    &format!("Tracker device keys ({name})"),
                    attributes(name),
                    bytes,
                    replace,
                    "application/octet-stream",
                )
                .map(drop)
                .map_err(unavailable)
        })
    }

    pub(super) fn delete(name: &str) -> Result<(), SecretStoreError> {
        with_collection(|collection| {
            for item in collection
                .search_items(attributes(name))
                .map_err(unavailable)?
            {
                item.delete().map_err(unavailable)?;
            }
            Ok(())
        })
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod os {
    use zeroize::Zeroizing;

    use super::SecretStoreError;

    fn missing() -> SecretStoreError {
        SecretStoreError::Unavailable("this platform has no supported credential store".to_owned())
    }

    pub(super) fn get(_: &str) -> Result<Option<Zeroizing<Vec<u8>>>, SecretStoreError> {
        Err(missing())
    }

    pub(super) fn set(_: &str, _: &[u8]) -> Result<(), SecretStoreError> {
        Err(missing())
    }

    pub(super) fn replace(_: &str, _: &[u8]) -> Result<(), SecretStoreError> {
        Err(missing())
    }

    pub(super) fn delete(_: &str) -> Result<(), SecretStoreError> {
        Err(missing())
    }
}
