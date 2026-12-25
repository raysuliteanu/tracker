//! What the store keeps for removing a device: verified device list entries
//! with a pending proposal apart, device manifests, device cuts on the roster
//! and their manifests, the intent to remove or retire a device, device names,
//! and this device's own state on its account's list.

#![allow(clippy::expect_used)]

use std::collections::BTreeMap;

use tracker_core::{AccountId, DeviceId, SyncAccountId};
use tracker_proto::{
    AccountKey, DeviceKey, DeviceListChain, DeviceListChange, DeviceListHash, DeviceListRecord,
    DeviceState, KeyCheck, ManifestHash, Sequence,
};
use tracker_store::{
    DeviceChange, DeviceChangeIntent, DeviceListEntryRecord, DeviceListRecord as Stored,
    Enrollment, EnrollmentState, Error, OwnDeviceState, RosterEntryRecord, RosterRecord, Store,
};

const ACCOUNT: SyncAccountId = SyncAccountId::from_bytes([40; 32]);
const ACCOUNT_KEY: [u8; 32] = [41; 32];
const OTHER: SyncAccountId = SyncAccountId::from_bytes([31; 32]);
const LAPTOP: DeviceId = DeviceId::from_bytes([1; 16]);
const PHONE: DeviceId = DeviceId::from_bytes([2; 16]);
const TABLET: DeviceId = DeviceId::from_bytes([3; 16]);
const STREAM: [u8; 32] = [60; 32];

fn store() -> (tempfile::TempDir, Store) {
    let home = tempfile::tempdir().expect("temp directory");
    let store = Store::open(home.path().join("tracker.sqlite3")).expect("store");
    (home, store)
}

fn reopen(home: &tempfile::TempDir) -> Store {
    Store::open(home.path().join("tracker.sqlite3")).expect("reopen")
}

/// Gives the store its own device ID, which signs what it pushes.
fn identify(store: &mut Store) -> DeviceId {
    let own = DeviceId::from_bytes([9; 16]);
    let write = store.begin_write().expect("write");
    write
        .ensure_identity(AccountId::from_bytes([3; 16]), own)
        .expect("identity");
    write.commit().expect("commit");
    own
}

fn entry(index: u64, record: Stored) -> DeviceListEntryRecord {
    DeviceListEntryRecord {
        index,
        record,
        entry: format!(r#"{{"index":{index}}}"#),
    }
}

fn add(device: DeviceId) -> Stored {
    Stored::Add {
        device,
        device_key: [device.as_bytes()[0] + 10; 32],
        time: 1_000 + u64::from(device.as_bytes()[0]),
    }
}

fn remove(device: DeviceId, count: u64) -> Stored {
    Stored::Remove {
        device,
        time: 2_000,
        count,
        manifest_hash: [70; 32],
    }
}

fn retire(device: DeviceId, time: u64) -> Stored {
    Stored::Retire { device, time }
}

/// The laptop, phone and tablet added; the tablet retired, then the phone
/// removed, and a keyring generation.
fn history() -> Vec<DeviceListEntryRecord> {
    vec![
        entry(1, add(LAPTOP)),
        entry(2, add(PHONE)),
        entry(3, add(TABLET)),
        // A device signs its own retirement, with any clock: no rule depends
        // on the time, so even one past SQLite's integers is kept.
        entry(4, retire(TABLET, u64::MAX)),
        entry(5, remove(PHONE, 2)),
        entry(
            6,
            Stored::Generation {
                generation: 1,
                key_check: [71; 32],
                time: 3_000,
            },
        ),
    ]
}

fn to_change(stored: &DeviceListEntryRecord) -> DeviceListChange {
    let record = match stored.record {
        Stored::Add {
            device,
            device_key,
            time,
        } => DeviceListRecord::Add {
            device_id: tracker_proto::DeviceId::from_bytes(*device.as_bytes()),
            device_key: DeviceKey::from_bytes(device_key),
            time,
        },
        Stored::Remove {
            device,
            time,
            count,
            manifest_hash,
        } => DeviceListRecord::Remove {
            device_id: tracker_proto::DeviceId::from_bytes(*device.as_bytes()),
            time,
            count,
            manifest_hash: ManifestHash::from_bytes(manifest_hash),
        },
        Stored::Retire { device, time } => DeviceListRecord::Retire {
            device_id: tracker_proto::DeviceId::from_bytes(*device.as_bytes()),
            time,
        },
        Stored::Generation {
            generation,
            key_check,
            time,
        } => DeviceListRecord::Generation {
            generation,
            key_check: KeyCheck::from_bytes(key_check),
            time,
        },
    };
    DeviceListChange {
        index: Sequence::new(stored.index).expect("positive"),
        record,
    }
}

#[test]
fn a_device_list_round_trips_and_resumes_its_chain() {
    let (home, store) = store();
    let entries = history();
    store
        .commit_device_list_entries(ACCOUNT, &ACCOUNT_KEY, &entries)
        .expect("commit");

    let store = reopen(&home);
    assert_eq!(
        store.device_list_entries(ACCOUNT).expect("entries"),
        entries,
        "every record comes back as committed, in index order"
    );
    assert_eq!(store.device_list_head(ACCOUNT).expect("head"), 6);
    assert_eq!(
        store.device_list_account_key(ACCOUNT).expect("key"),
        Some(ACCOUNT_KEY)
    );

    let changes = store
        .device_list_entries(ACCOUNT)
        .expect("entries")
        .iter()
        .map(to_change)
        .collect();
    let chain = DeviceListChain::resume(
        AccountKey::from_bytes(ACCOUNT_KEY),
        Sequence::new(store.device_list_head(ACCOUNT).expect("head")).expect("positive"),
        DeviceListHash::from_bytes([9; 32]),
        changes,
    )
    .expect("the stored entries describe a verified list");
    let state =
        |device: DeviceId| chain.state(tracker_proto::DeviceId::from_bytes(*device.as_bytes()));
    assert_eq!(state(LAPTOP), Some(DeviceState::Live));
    assert_eq!(state(PHONE), Some(DeviceState::Removed));
    assert_eq!(state(TABLET), Some(DeviceState::Retired));
    assert_eq!(chain.generation(), 1);
}

#[test]
fn lists_of_several_accounts_are_kept_apart() {
    let (_home, store) = store();
    store
        .commit_device_list_entries(ACCOUNT, &ACCOUNT_KEY, &history()[..2])
        .expect("own");
    store
        .commit_device_list_entries(OTHER, &[32; 32], &[entry(1, add(PHONE))])
        .expect("another account may list the same device ID");

    assert_eq!(store.device_list_head(ACCOUNT).expect("head"), 2);
    assert_eq!(store.device_list_head(OTHER).expect("head"), 1);
    assert_eq!(
        store
            .device_list_head(SyncAccountId::from_bytes([1; 32]))
            .expect("head"),
        0,
        "a list with no verified entry"
    );
    assert_eq!(
        store
            .device_list_account_key(SyncAccountId::from_bytes([1; 32]))
            .expect("key"),
        None
    );
}

#[test]
fn entries_that_do_not_follow_the_verified_list_are_refused() {
    let (_home, store) = store();
    let entries = history();
    store
        .commit_device_list_entries(ACCOUNT, &ACCOUNT_KEY, &entries[..3])
        .expect("commit");

    store
        .commit_device_list_entries(ACCOUNT, &ACCOUNT_KEY, &entries[..4])
        .expect("entries already stored are skipped when identical");
    assert!(matches!(
        store.commit_device_list_entries(ACCOUNT, &ACCOUNT_KEY, &[entry(2, add(TABLET))]),
        Err(Error::DeviceListConflict(2))
    ));
    assert!(matches!(
        store.commit_device_list_entries(ACCOUNT, &ACCOUNT_KEY, &[entries[5].clone()]),
        Err(Error::DeviceListGap {
            expected: 5,
            found: 6
        })
    ));
    assert!(matches!(
        store.commit_device_list_entries(ACCOUNT, &[42; 32], &[entries[4].clone()]),
        Err(Error::DeviceListKey)
    ));

    let refused = [
        ("an added device again", add(LAPTOP)),
        (
            "an added key again",
            Stored::Add {
                device: DeviceId::from_bytes([9; 16]),
                device_key: [11; 32],
                time: 0,
            },
        ),
        (
            "a device never added",
            remove(DeviceId::from_bytes([9; 16]), 0),
        ),
        ("a retirement after a retirement", retire(TABLET, 1)),
        (
            "a generation that skips one",
            Stored::Generation {
                generation: 2,
                key_check: [0; 32],
                time: 0,
            },
        ),
    ];
    for (case, record) in refused {
        assert!(
            matches!(
                store.commit_device_list_entries(ACCOUNT, &ACCOUNT_KEY, &[entry(5, record)]),
                Err(Error::DeviceListRecord(5))
            ),
            "{case}"
        );
    }
    store
        .commit_device_list_entries(ACCOUNT, &ACCOUNT_KEY, &[entry(5, remove(TABLET, 0))])
        .expect("a removal may follow a retirement");
    assert!(matches!(
        store.commit_device_list_entries(ACCOUNT, &ACCOUNT_KEY, &[entry(6, retire(TABLET, 1))]),
        Err(Error::DeviceListRecord(6))
    ));
    assert!(matches!(
        store.commit_device_list_entries(ACCOUNT, &ACCOUNT_KEY, &[entry(6, remove(TABLET, 0))]),
        Err(Error::DeviceListRecord(6))
    ));
    assert!(matches!(
        store.commit_device_list_entries(OTHER, &[32; 32], &[entry(1, retire(PHONE, 1))]),
        Err(Error::DeviceListRecord(1))
    ));
}

#[test]
fn a_proposed_entry_is_not_a_verified_one() {
    let (home, store) = store();
    let entries = history();
    store
        .commit_device_list_entries(ACCOUNT, &ACCOUNT_KEY, &entries[..2])
        .expect("commit");
    store
        .propose_device_list_entry(ACCOUNT, 3, r#"{"proposed":3}"#)
        .expect("propose");

    let store = reopen(&home);
    assert_eq!(
        store.device_list_proposal(ACCOUNT).expect("proposal"),
        Some((3, r#"{"proposed":3}"#.to_owned())),
        "kept across a restart, so a retry sends the same bytes"
    );
    assert_eq!(store.device_list_head(ACCOUNT).expect("head"), 2);
    assert_eq!(
        store.device_list_entries(ACCOUNT).expect("entries").len(),
        2
    );

    store
        .propose_device_list_entry(ACCOUNT, 3, r#"{"again":3}"#)
        .expect("one proposal per list; a new one replaces it");
    assert_eq!(
        store.device_list_proposal(ACCOUNT).expect("proposal"),
        Some((3, r#"{"again":3}"#.to_owned()))
    );

    store
        .commit_device_list_entries(ACCOUNT, &ACCOUNT_KEY, &entries[2..3])
        .expect("commit");
    assert_eq!(
        store.device_list_proposal(ACCOUNT).expect("proposal"),
        None,
        "confirmed or lost the race once the head reaches it"
    );
}

#[test]
fn a_verified_device_manifest_is_stored_with_the_list() {
    let (home, store) = store();
    let entries = history();
    store
        .commit_device_list_entries(ACCOUNT, &ACCOUNT_KEY, &entries)
        .expect("commit");

    assert_eq!(store.device_manifest(ACCOUNT, PHONE).expect("none"), None);
    assert_eq!(
        store
            .device_manifest_lists(ACCOUNT, PHONE, &[1; 32])
            .expect("none"),
        None,
        "with no verified manifest, the envelope waits"
    );
    assert!(matches!(
        store.store_device_manifest(ACCOUNT, LAPTOP, &[]),
        Err(Error::NoDeviceRemoval)
    ));
    assert!(matches!(
        store.store_device_manifest(ACCOUNT, TABLET, &[]),
        Err(Error::NoDeviceRemoval),
    ));
    for wrong in [
        vec![[1; 32]],
        vec![[2; 32], [1; 32]],
        vec![[1; 32], [1; 32]],
        vec![[1; 32], [2; 32], [3; 32]],
    ] {
        assert!(
            matches!(
                store.store_device_manifest(ACCOUNT, PHONE, &wrong),
                Err(Error::DeviceManifest)
            ),
            "{wrong:?}"
        );
    }

    let digests = [[1; 32], [2; 32]];
    store
        .store_device_manifest(ACCOUNT, PHONE, &digests)
        .expect("store");
    store
        .store_device_manifest(ACCOUNT, PHONE, &digests)
        .expect("the same manifest again");
    assert!(matches!(
        store.store_device_manifest(ACCOUNT, PHONE, &[[1; 32], [3; 32]]),
        Err(Error::DeviceManifest)
    ));

    let store = reopen(&home);
    assert_eq!(
        store.device_manifest(ACCOUNT, PHONE).expect("stored"),
        Some(digests.to_vec()),
        "in ascending order, for a repair to put again"
    );
    assert_eq!(
        store
            .device_manifest_lists(ACCOUNT, PHONE, &[2; 32])
            .expect("listed"),
        Some(true)
    );
    assert_eq!(
        store
            .device_manifest_lists(ACCOUNT, PHONE, &[3; 32])
            .expect("not listed"),
        Some(false)
    );
    assert_eq!(
        store
            .device_manifest_lists(OTHER, PHONE, &[2; 32])
            .expect("another account's device"),
        None
    );
}

fn roster_entry(index: u64, record: RosterRecord) -> RosterEntryRecord {
    RosterEntryRecord {
        index,
        record,
        entry: format!(r#"{{"roster":{index}}}"#),
    }
}

fn device_cut(account: SyncAccountId, device: DeviceId, count: u64) -> RosterRecord {
    RosterRecord::DeviceCut {
        account,
        device,
        count,
        manifest_hash: [72; 32],
    }
}

/// The owner and a member at epoch 2, then a device cut for each.
fn roster() -> Vec<RosterEntryRecord> {
    vec![
        roster_entry(
            1,
            RosterRecord::Owner {
                account_key: ACCOUNT_KEY,
                person: AccountId::from_bytes([3; 16]),
                epoch: 2,
            },
        ),
        roster_entry(
            2,
            RosterRecord::Add {
                account: OTHER,
                account_key: [32; 32],
                person: AccountId::from_bytes([30; 16]),
                epoch: 2,
            },
        ),
        roster_entry(3, device_cut(OTHER, PHONE, 1)),
        roster_entry(4, device_cut(ACCOUNT, PHONE, 0)),
    ]
}

#[test]
fn a_device_cut_is_a_roster_record_with_its_manifest() {
    let (home, store) = store();
    let entries = roster();
    store
        .commit_roster_entries(ACCOUNT, &STREAM, &entries)
        .expect("commit");

    let store = reopen(&home);
    assert_eq!(
        store.roster_entries(ACCOUNT, &STREAM).expect("entries"),
        entries
    );
    assert_eq!(
        store.roster_epoch(ACCOUNT, &STREAM).expect("epoch"),
        Some(2),
        "a device cut does not change the roster epoch"
    );
    assert_eq!(
        store
            .membership(ACCOUNT, &STREAM, OTHER)
            .expect("membership")
            .len(),
        1,
        "nor the membership"
    );

    assert_eq!(
        store
            .device_cut_manifest_lists(ACCOUNT, &STREAM, OTHER, PHONE, &[5; 32])
            .expect("none yet"),
        None
    );
    assert!(matches!(
        store.store_device_cut_manifest(ACCOUNT, &STREAM, OTHER, LAPTOP, &[[5; 32]]),
        Err(Error::NoDeviceCut)
    ));
    assert!(matches!(
        store.store_device_cut_manifest(ACCOUNT, &STREAM, OTHER, PHONE, &[]),
        Err(Error::DeviceCutManifest)
    ));
    store
        .store_device_cut_manifest(ACCOUNT, &STREAM, OTHER, PHONE, &[[5; 32]])
        .expect("store");
    store
        .store_device_cut_manifest(ACCOUNT, &STREAM, ACCOUNT, PHONE, &[])
        .expect("an empty manifest is still a verified one");

    let store = reopen(&home);
    assert_eq!(
        store
            .device_cut_manifest(ACCOUNT, &STREAM, OTHER, PHONE)
            .expect("stored"),
        Some(vec![[5; 32]])
    );
    assert_eq!(
        store
            .device_cut_manifest(ACCOUNT, &STREAM, ACCOUNT, PHONE)
            .expect("stored"),
        Some(Vec::new())
    );
    assert_eq!(
        store
            .device_cut_manifest_lists(ACCOUNT, &STREAM, OTHER, PHONE, &[5; 32])
            .expect("listed"),
        Some(true)
    );
    assert_eq!(
        store
            .device_cut_manifest_lists(ACCOUNT, &STREAM, ACCOUNT, PHONE, &[5; 32])
            .expect("not listed"),
        Some(false)
    );
}

#[test]
fn a_device_cut_the_roster_cannot_hold_is_refused() {
    let (_home, store) = store();
    let entries = roster();
    store
        .commit_roster_entries(ACCOUNT, &STREAM, &entries[..3])
        .expect("commit");
    for (case, record) in [
        ("a second cut of one device", device_cut(OTHER, PHONE, 1)),
        (
            "an account never listed",
            device_cut(SyncAccountId::from_bytes([1; 32]), PHONE, 1),
        ),
    ] {
        assert!(
            matches!(
                store.commit_roster_entries(ACCOUNT, &STREAM, &[roster_entry(4, record)]),
                Err(Error::RosterRecord(4))
            ),
            "{case}"
        );
    }
}

#[test]
fn a_device_change_intent_survives_a_restart() {
    let (home, mut store) = store();
    let own = identify(&mut store);
    let removal = DeviceChangeIntent {
        device: PHONE,
        change: DeviceChange::Remove,
    };
    let retirement = DeviceChangeIntent {
        device: own,
        change: DeviceChange::Retire,
    };
    store.record_device_change_intent(&removal).expect("remove");
    store
        .record_device_change_intent(&removal)
        .expect("the same intent again, as a command run again");
    store
        .record_device_change_intent(&retirement)
        .expect("retire");

    let store = reopen(&home);
    let mut expected = vec![removal, retirement];
    expected.sort_by_key(|intent| intent.device);
    assert_eq!(store.device_change_intents().expect("intents"), expected);

    assert!(
        matches!(
            store.record_device_change_intent(&DeviceChangeIntent {
                device: own,
                change: DeviceChange::Remove,
            }),
            Err(Error::DeviceChange)
        ),
        "a device does not remove itself"
    );
    assert!(
        matches!(
            store.record_device_change_intent(&DeviceChangeIntent {
                device: PHONE,
                change: DeviceChange::Retire,
            }),
            Err(Error::DeviceChange)
        ),
        "a device retires only itself"
    );

    store.forget_device_change_intent(PHONE).expect("forget");
    assert_eq!(
        store.device_change_intents().expect("intents"),
        [retirement]
    );
}

#[test]
fn device_names_are_the_keyring_image() {
    let (home, store) = store();
    let names = BTreeMap::from([
        (LAPTOP, "kidoni".to_owned()),
        (PHONE, "Ray's phone".to_owned()),
    ]);
    store.replace_device_names(&names).expect("replace");
    let store = reopen(&home);
    assert_eq!(store.device_names().expect("names"), names);

    let renamed = BTreeMap::from([(PHONE, "pixel".to_owned())]);
    store.replace_device_names(&renamed).expect("replace");
    assert_eq!(store.device_names().expect("names"), renamed);

    assert!(
        store
            .replace_device_names(&BTreeMap::from([(LAPTOP, "x".repeat(65))]))
            .is_err(),
        "a name has at most 64 bytes"
    );
    assert_eq!(
        store.device_names().expect("names"),
        renamed,
        "a refused image changes nothing"
    );
}

fn enroll(store: &Store) {
    store
        .begin_enrollment(&Enrollment {
            relay: "https://relay.example".to_owned(),
            account_id: *ACCOUNT.as_bytes(),
            account_key: ACCOUNT_KEY,
            keyring_stream: [42; 32],
            device_key: [43; 32],
            certificate: [44; 64],
            secret_backend: "file".to_owned(),
            state: EnrollmentState::Registering,
        })
        .expect("enroll");
    store.complete_enrollment().expect("complete");
}

#[test]
fn this_device_reads_its_own_state_from_its_accounts_verified_list() {
    let (home, mut store) = store();
    let own = identify(&mut store);
    assert_eq!(
        store.own_device_state().expect("state"),
        None,
        "not enrolled"
    );
    enroll(&store);
    assert_eq!(
        store.own_device_state().expect("state"),
        None,
        "an account with no list"
    );

    store
        .commit_device_list_entries(ACCOUNT, &ACCOUNT_KEY, &[entry(1, add(LAPTOP))])
        .expect("commit");
    store
        .commit_device_list_entries(OTHER, &[32; 32], &[entry(1, add(own))])
        .expect("another account's list says nothing of this device");
    assert_eq!(
        store.own_device_state().expect("state"),
        Some(OwnDeviceState::NotListed)
    );

    store
        .commit_device_list_entries(ACCOUNT, &ACCOUNT_KEY, &[entry(2, add(own))])
        .expect("commit");
    assert_eq!(
        store.own_device_state().expect("state"),
        Some(OwnDeviceState::Live)
    );

    store
        .commit_device_list_entries(ACCOUNT, &ACCOUNT_KEY, &[entry(3, retire(own, 5))])
        .expect("commit");
    assert_eq!(
        store.own_device_state().expect("state"),
        Some(OwnDeviceState::Retired { index: 3, time: 5 })
    );

    store
        .commit_device_list_entries(ACCOUNT, &ACCOUNT_KEY, &[entry(4, remove(own, 0))])
        .expect("commit");
    assert_eq!(
        store.own_device_state().expect("state"),
        Some(OwnDeviceState::Removed {
            index: 4,
            time: 2_000,
            reported: false
        })
    );
    store.mark_own_removal_reported().expect("report");
    store
        .mark_own_removal_reported()
        .expect("reporting again changes nothing");
    let store = reopen(&home);
    assert_eq!(
        store.own_device_state().expect("state"),
        Some(OwnDeviceState::Removed {
            index: 4,
            time: 2_000,
            reported: true
        }),
        "warned once"
    );
}
