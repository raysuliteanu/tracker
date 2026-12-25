#![allow(clippy::expect_used)]

use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
};

use tracker_crypto::{DeviceSigningKey, KeyringKey, OpIdKey};
use tracker_sync::{
    DeviceSecrets, FileSecretStore, OsSecretStore, SecretBackend, SecretStore, SecretStoreError,
};

fn secrets(seed: u8) -> DeviceSecrets {
    DeviceSecrets {
        device: DeviceSigningKey::from_seed([seed; 32]),
        keyring_key: KeyringKey::from_bytes([seed + 1; 32]),
        op_id_key: OpIdKey::from_bytes([seed + 2; 32]),
    }
}

fn assert_same(left: &DeviceSecrets, right: &DeviceSecrets) {
    assert_eq!(left.device.seed(), right.device.seed());
    assert_eq!(left.keyring_key.expose(), right.keyring_key.expose());
    assert_eq!(left.op_id_key.expose(), right.op_id_key.expose());
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path)
        .expect("metadata")
        .permissions()
        .mode()
        & 0o777
}

fn file_store(home: &Path) -> FileSecretStore {
    FileSecretStore::new(home.join("secrets"), "device-1")
}

#[test]
fn the_file_store_saves_loads_and_deletes() {
    let home = tempfile::tempdir().expect("temp directory");
    let store = file_store(home.path());
    assert!(store.load().expect("load").is_none());

    store.save(&secrets(1)).expect("save");
    assert_same(&store.load().expect("load").expect("saved"), &secrets(1));

    store.delete().expect("delete");
    assert!(store.load().expect("load").is_none());
    store.delete().expect("deleting again is fine");
}

#[test]
fn the_file_store_is_owner_only_and_leaves_no_temporary_files() {
    let home = tempfile::tempdir().expect("temp directory");
    file_store(home.path()).save(&secrets(1)).expect("save");

    let directory = home.path().join("secrets");
    assert_eq!(mode(&directory), 0o700);
    let names: Vec<_> = fs::read_dir(&directory)
        .expect("directory")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    assert_eq!(names, ["device-1.key"]);
    assert_eq!(mode(&directory.join("device-1.key")), 0o600);
}

#[test]
fn the_file_store_replaces_only_the_secrets_it_is_told_about() {
    let home = tempfile::tempdir().expect("temp directory");
    let store = file_store(home.path());
    store.save(&secrets(1)).expect("save");

    assert!(matches!(
        store.replace(&secrets(7), &secrets(4)),
        Err(SecretStoreError::AlreadyExists)
    ));
    assert_same(&store.load().expect("load").expect("kept"), &secrets(1));

    store.replace(&secrets(1), &secrets(4)).expect("replace");
    assert_same(&store.load().expect("load").expect("new"), &secrets(4));
    store
        .replace(&secrets(1), &secrets(4))
        .expect("replacing again is fine");
    let directory = home.path().join("secrets");
    let names: Vec<_> = fs::read_dir(&directory)
        .expect("directory")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    assert_eq!(names, ["device-1.key"], "no temporary file is left");
    assert_eq!(mode(&directory.join("device-1.key")), 0o600);
}

#[test]
fn saving_never_replaces_other_secrets() {
    let home = tempfile::tempdir().expect("temp directory");
    let store = file_store(home.path());
    store.save(&secrets(1)).expect("save");

    store
        .save(&secrets(1))
        .expect("saving the same secrets again is fine");
    assert!(matches!(
        store.save(&secrets(5)),
        Err(SecretStoreError::AlreadyExists)
    ));
    assert_same(&store.load().expect("load").expect("saved"), &secrets(1));
}

#[test]
fn concurrent_first_saves_keep_exactly_one() {
    let home = tempfile::tempdir().expect("temp directory");
    let results: Vec<_> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..8u8)
            .map(|seed| {
                let path = home.path();
                scope.spawn(move || (seed * 10, file_store(path).save(&secrets(seed * 10))))
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().expect("thread"))
            .collect()
    });

    let winners: Vec<u8> = results
        .iter()
        .filter(|(_, result)| result.is_ok())
        .map(|(seed, _)| *seed)
        .collect();
    assert_eq!(winners.len(), 1, "{results:?}");
    assert!(
        results
            .iter()
            .all(|(_, result)| matches!(result, Ok(()) | Err(SecretStoreError::AlreadyExists)))
    );
    assert_same(
        &file_store(home.path())
            .load()
            .expect("load")
            .expect("saved"),
        &secrets(winners[0]),
    );
}

#[test]
fn the_file_store_refuses_files_others_can_read() {
    let home = tempfile::tempdir().expect("temp directory");
    let store = file_store(home.path());
    store.save(&secrets(1)).expect("save");
    let file = home.path().join("secrets/device-1.key");

    fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).expect("chmod");
    assert!(matches!(store.load(), Err(SecretStoreError::Insecure(_))));

    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).expect("chmod");
    fs::set_permissions(
        home.path().join("secrets"),
        fs::Permissions::from_mode(0o755),
    )
    .expect("chmod");
    assert!(matches!(store.load(), Err(SecretStoreError::Insecure(_))));
    assert!(matches!(
        store.save(&secrets(1)),
        Err(SecretStoreError::Insecure(_))
    ));
}

#[test]
fn the_file_store_refuses_symlinks() {
    let home = tempfile::tempdir().expect("temp directory");
    let elsewhere = tempfile::tempdir().expect("temp directory");
    file_store(elsewhere.path())
        .save(&secrets(1))
        .expect("save");

    // A linked file.
    fs::create_dir(home.path().join("secrets")).expect("directory");
    fs::set_permissions(
        home.path().join("secrets"),
        fs::Permissions::from_mode(0o700),
    )
    .expect("chmod");
    symlink(
        elsewhere.path().join("secrets/device-1.key"),
        home.path().join("secrets/device-1.key"),
    )
    .expect("symlink");
    assert!(file_store(home.path()).load().is_err());

    // A linked directory.
    let other_home = tempfile::tempdir().expect("temp directory");
    symlink(
        elsewhere.path().join("secrets"),
        other_home.path().join("secrets"),
    )
    .expect("symlink");
    assert!(matches!(
        file_store(other_home.path()).load(),
        Err(SecretStoreError::Insecure(_))
    ));
    assert!(matches!(
        file_store(other_home.path()).save(&secrets(2)),
        Err(SecretStoreError::Insecure(_))
    ));
}

#[test]
fn a_damaged_file_is_reported() {
    let home = tempfile::tempdir().expect("temp directory");
    let store = file_store(home.path());
    store.save(&secrets(1)).expect("save");
    let file = home.path().join("secrets/device-1.key");

    let mut bytes = fs::read(&file).expect("read");
    bytes.pop();
    fs::write(&file, &bytes).expect("write");
    assert!(matches!(store.load(), Err(SecretStoreError::Corrupt)));

    bytes.push(0);
    bytes[0] = 99;
    fs::write(&file, &bytes).expect("write");
    assert!(matches!(store.load(), Err(SecretStoreError::Corrupt)));
}

/// Nothing this crate prints may contain key bytes.
#[test]
fn secrets_never_appear_in_output() {
    let home = tempfile::tempdir().expect("temp directory");
    let store = file_store(home.path());
    store.save(&secrets(1)).expect("save");
    let refused = store.save(&secrets(5)).expect_err("different secrets");
    let printed = format!(
        "{:?} {:?} {refused} {refused:?} {:?}",
        secrets(1),
        store,
        store.load()
    );

    for byte in [1u8, 2, 3] {
        let hex = format!("{byte:02x}{byte:02x}");
        let decimal = format!("{byte}, {byte}, {byte}");
        assert!(
            !printed.contains(&hex) && !printed.contains(&decimal),
            "{printed}"
        );
    }
}

#[test]
fn backends_are_named_for_the_enrollment_record() {
    for backend in [SecretBackend::Os, SecretBackend::File] {
        assert_eq!(backend.as_str().parse(), Ok(backend));
    }
    assert_eq!(SecretBackend::Os.as_str(), "os");
    assert_eq!(SecretBackend::File.as_str(), "file");
    assert!("keychain".parse::<SecretBackend>().is_err());
}

/// Uses the real Keychain or Secret Service, so it runs only when asked:
/// `TRACKER_TEST_OS_KEYSTORE=1`.
#[test]
fn the_os_store_saves_loads_and_deletes() {
    if std::env::var_os("TRACKER_TEST_OS_KEYSTORE").is_none() {
        return;
    }
    let name = format!("test-{}", std::process::id());
    let store = OsSecretStore::new(&name);
    store.delete().expect("start clean");

    store.save(&secrets(1)).expect("save");
    let loaded = store.load();
    let refused = store.save(&secrets(5));
    store.delete().expect("delete");

    assert_same(&loaded.expect("load").expect("saved"), &secrets(1));
    assert!(matches!(refused, Err(SecretStoreError::AlreadyExists)));
    assert!(store.load().expect("load").is_none());
}

/// ADR 0008: the Keychain prompts a rebuilt binary, so macOS uses the file.
#[test]
fn the_default_backend_works_unattended_after_an_upgrade() {
    let expected = if cfg!(target_os = "macos") {
        SecretBackend::File
    } else {
        SecretBackend::Os
    };

    assert_eq!(SecretBackend::platform_default(), expected);
}
