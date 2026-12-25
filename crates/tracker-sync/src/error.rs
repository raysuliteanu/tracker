//! Sync errors: an unreachable or misbehaving relay, a rejected request,
//! enrollment and secret problems, a relay behind this device (fixed by
//! `tracker sync repair`), and failures of the local store or lock.

use thiserror::Error;
use tracker_crypto::EntropyError;
use tracker_proto::ErrorCode;

use crate::{SecretStoreError, TransportError};

#[derive(Debug, Error)]
pub enum SyncError {
    #[error("the relay cannot be reached: {0}")]
    Offline(String),
    #[error("the connection to the relay failed: {0}")]
    Connection(String),
    /// The relay answered with a protocol error.
    #[error(
        "the relay refused the request with status {status}: {code:?}{}",
        request_id.as_deref().map(|id| format!(" (relay request {id})")).unwrap_or_default()
    )]
    Rejected {
        status: u16,
        code: ErrorCode,
        index: Option<u64>,
        retry_after: Option<u64>,
        /// The relay's ID for the request, which its operator can find in
        /// the relay's log.
        request_id: Option<String>,
    },
    /// The relay refused a session proof from this enrolled device. It
    /// answers alike for an unknown device or account and a bad proof, so
    /// the device infers the likely cause: the relay lost it, as after a
    /// restore. A relay configured for another origin than the one the
    /// device signs for is refused the same way, and repair cannot fix it.
    #[error(
        "the relay refused this device's sign-in, most likely because it lost this device or its account, as after a restore from an older backup; run tracker sync repair. If repair is refused too, the relay may be set up for another origin than {origin}{}",
        request_id.as_deref().map(|id| format!(" (relay request {id})")).unwrap_or_default()
    )]
    SignInRefused {
        origin: String,
        request_id: Option<String>,
    },
    #[error("the relay's response breaks the protocol: {0}")]
    InvalidResponse(String),
    /// The relay returned account or keyring IDs other than the phrase's.
    #[error("the relay reported another account than the recovery phrase's")]
    IdentityMismatch,
    #[error("this store is already enrolled in another sync account or relay")]
    AlreadyEnrolled,
    #[error("sync is not enabled for this store")]
    NotEnrolled,
    #[error("the device keys for this store are missing or belong to another account")]
    SecretsMissing,
    /// A record that is not authentic: bad signature or certificate, wrong
    /// stream, or a sequence gap. The stream stops and keeps its cursor.
    #[error("the relay returned a record that is not authentic: {0}")]
    RelayFault(String),
    /// The relay holds less than this store already pulled, as after a
    /// restore from a backup. `tracker sync repair` fixes it.
    #[error("the relay has lost records that this device already has; run tracker sync repair")]
    RelayBehind,
    /// The keyring breaks its rules. Sync stops, because continuing could
    /// encrypt under the wrong key.
    #[error("the keyring is inconsistent: {0}")]
    Keyring(String),
    #[error("another sync is running for this store")]
    Busy,
    /// The account's device list holds what this version cannot read: a
    /// record type it does not know, or a new keyring generation. Sync
    /// stops.
    #[error("{0}; an upgrade is needed")]
    UpgradeNeeded(String),
    /// The verified device list removed this device. Sync is now off and the
    /// store is kept. It is returned once.
    #[error(
        "this device was removed from your account on {}; its tasks stay here and no longer sync",
        date(*time)
    )]
    DeviceRemoved {
        /// The removal's time, in seconds since 1970, from the list.
        time: u64,
    },
    /// The verified device list says that this device retired. Sync is now
    /// off and the store is kept.
    #[error(
        "this device retired from your account on {}; its tasks stay here and no longer sync",
        date(*time)
    )]
    DeviceRetired { time: u64 },
    /// The account has a device list that does not hold this device, as
    /// after a join stopped before its entry. The relay serves it nothing
    /// but the list.
    #[error(
        "this device is enrolled but not on the account's device list; join again with the recovery phrase to finish adding it"
    )]
    DeviceNotListed,
    /// One of the account's own streams holds an envelope of a removed
    /// device whose device manifest this device has not verified, after one
    /// refresh of the list. The stream waits there, keeping its cursor.
    #[error(
        "a device of this account was removed, and its removal cannot be read here yet; the stream waits until it can"
    )]
    DeviceRemovalUnreadable,
    /// `Info.device_list` is absent or false, so no device can be removed or
    /// retire. Nothing was sent.
    #[error(
        "the relay does not keep device lists; it must be upgraded before a device can be removed or retire"
    )]
    RelayWithoutDeviceList,
    /// The account has no device list, so this device cannot retire. Nothing
    /// was sent.
    #[error(
        "this account has no device list yet; creating one needs the recovery phrase once, which removing a device or joining a device does"
    )]
    NoDeviceList,
    /// `tracker sync repair` found that the relay does not keep device lists,
    /// and this account has one. Repair cannot return the list, so it stops.
    #[error(
        "the relay does not keep device lists, and this account has one; repair cannot return it until the relay is upgraded"
    )]
    DeviceListNotKept,
    /// `tracker sync repair` could not return the account's device list to
    /// the relay, and stopped before the keyring and the streams.
    #[error("repair stopped at the account's device list: {0}")]
    DeviceListRepair(DeviceListRepairStop),
    /// A device does not remove itself; it retires. Nothing was sent.
    #[error("a device cannot remove itself; retire it instead")]
    RemoveSelf,
    /// The device to remove is not on the account's device list, nor, for an
    /// account with no list, among the devices that the account certified.
    #[error("the account has no device {device}")]
    UnknownDevice { device: tracker_core::DeviceId },
    /// The removed device's manifest would list more envelopes than the relay
    /// takes. The removal changed nothing.
    #[error(
        "the device signed {count} changes, more than the {limit} that the relay takes in a device manifest; nothing was removed"
    )]
    DeviceManifestTooLarge { count: u64, limit: u64 },
    /// The relay kept answering that the account's streams or device list
    /// changed while the removal was being built. Nothing took effect.
    #[error(
        "the account's streams kept changing while the removal of device {device} was built; nothing was removed, run it again"
    )]
    DeviceRemovalRaced { device: tracker_core::DeviceId },
    /// A shared project's stream holds an envelope of a key epoch that a
    /// removal closed and whose cut this device has not verified, after one
    /// refresh of the roster. The stream waits there, keeping its cursor,
    /// until the owner's device finishes the removal.
    #[cfg(feature = "sharing")]
    #[error(
        "a member's removal from the shared project is in progress; its stream waits until the owner's device finishes it"
    )]
    RemovalInProgress,
    /// A shared project's stream holds an envelope of a device for which the
    /// roster holds a device cut whose manifest this device has not
    /// verified, after one refresh of the roster. The stream waits there,
    /// keeping its cursor.
    #[cfg(feature = "sharing")]
    #[error(
        "a device was removed from a person's account, and its device cut in the shared project cannot be read here yet; the stream waits until it can"
    )]
    DeviceCutUnreadable,
    /// `tracker sync repair` restored what it could and skipped these shared
    /// projects: each waits for its owner's repair or stopped on a relay
    /// fault. Its report says which.
    #[cfg(feature = "sharing")]
    #[error(
        "repair skipped shared projects {}: a project waits for its owner's repair, or the relay is at fault with it; run tracker sync repair again once the owner has",
        ids(projects)
    )]
    RepairIncomplete {
        projects: Vec<tracker_core::ProjectId>,
    },
    /// `tracker sync repair --relay` is refused while the store holds a
    /// shared project, as owner or member: the other people would be left
    /// on this relay. Nothing was sent.
    #[cfg(feature = "sharing")]
    #[error(
        "tracker sync repair --relay is refused while this store holds shared projects ({}); the other people would be left on the current relay",
        ids(projects)
    )]
    MoveRefused {
        projects: Vec<tracker_core::ProjectId>,
    },
    #[error(transparent)]
    Store(#[from] tracker_store::Error),
    #[error(transparent)]
    Secrets(#[from] SecretStoreError),
    #[error(transparent)]
    Entropy(#[from] EntropyError),
    #[error("could not use the sync lock: {0}")]
    Lock(#[from] std::io::Error),
}

/// Why `tracker sync repair` stopped while returning the account's device
/// list (docs/sync-wire-protocol.md, "Repair with device lists").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum DeviceListRepairStop {
    /// The relay holds another entry at `index` than the one this device
    /// verified.
    #[error(
        "the relay holds another entry {index} of the list than the one this device verified, as when a device joins a restored relay before an existing device has repaired"
    )]
    Conflict { index: u64 },
    /// This device holds no verified manifest for the removal in entry
    /// `index`, so it cannot put the manifest that the relay needs first.
    #[error(
        "this device holds no verified manifest for the removal of device {device} in entry {index}; run tracker sync repair on another device of the account"
    )]
    NoManifest {
        index: u64,
        device: tracker_core::DeviceId,
    },
    /// The relay's list does not hold this device, which may then put no
    /// manifest, and a removal comes before this device's own entry.
    #[error(
        "the relay's list does not hold this device yet, and the removal of device {device} in entry {index}, which comes first, needs a manifest that only a device on the list may put; run tracker sync repair on another device of the account first"
    )]
    NotListed {
        index: u64,
        device: tracker_core::DeviceId,
    },
    /// The relay refuses the removal in entry `index` with its manifest put:
    /// one of the account's streams holds an envelope of the removed device
    /// that the manifest lacks.
    #[error(
        "the relay refuses the removal of device {device} in entry {index}: it holds changes that the device signed and the removal's manifest lacks, as when the removed device synced with the restored relay before repair"
    )]
    RemovalRefused {
        index: u64,
        device: tracker_core::DeviceId,
    },
    /// The relay refuses entry `index`, which this device verified, for
    /// another reason: a device ID or key that it holds otherwise.
    #[error("the relay refuses entry {index} of the list, which this device verified")]
    Refused { index: u64 },
}

impl SyncError {
    /// Whether the error stops one project's stream, which is reported while
    /// the other streams go on: a record that is not authentic, a relay
    /// behind this device, a missing key, or a removal in progress.
    pub(crate) fn stops_one_stream(&self) -> bool {
        match self {
            Self::RelayFault(_)
            | Self::RelayBehind
            | Self::Keyring(_)
            | Self::DeviceRemovalUnreadable => true,
            #[cfg(feature = "sharing")]
            Self::RemovalInProgress | Self::DeviceCutUnreadable => true,
            _ => false,
        }
    }
}

/// A time in seconds since 1970 as its UTC date, `YYYY-MM-DD`.
fn date(time: u64) -> String {
    // Days to a civil date, after Howard Hinnant's `civil_from_days`.
    let days = time / 86_400 + 719_468;
    let era = days / 146_097;
    let day_of_era = days % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(feature = "sharing")]
fn ids(projects: &[tracker_core::ProjectId]) -> String {
    projects
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

impl From<TransportError> for SyncError {
    fn from(error: TransportError) -> Self {
        match error {
            TransportError::Offline(detail) => Self::Offline(detail),
            TransportError::Connection(detail) => Self::Connection(detail),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn dates_are_utc_days() {
        assert_eq!(super::date(0), "1970-01-01");
        assert_eq!(super::date(951_782_400), "2000-02-29");
        assert_eq!(super::date(1_798_761_599), "2026-12-31");
    }
}
