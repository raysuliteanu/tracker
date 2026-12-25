//! Cut manifests: the digests of the envelopes that a closed key epoch holds,
//! which a roster cut record signs by hash. See "The cut manifest" in
//! `docs/sync-encryption.md` and "Cut manifests" in
//! `docs/sync-wire-protocol.md`.
//!
//! Also the two manifests of device removal, which have the same form: the
//! device manifest, which a device list removal record signs, and the device
//! cut manifest, which a roster device cut record signs. See "The device
//! manifest" and "Device cuts in shared projects" in
//! `docs/sync-encryption.md`.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::{
    DeviceId, EnvelopeDigest, ManifestHash, StreamId, SyncAccountId, UnsupportedVersion, VERSION,
    message::{json_objects, nullable},
};

/// Why a manifest does not match its cut. A client treats each as a relay
/// fault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum InvalidManifest {
    #[error("the roster has no cut for the manifest's epoch")]
    NoCut,
    #[error("the device list has not removed the manifest's device")]
    NoRemoval,
    #[error("the roster has no device cut for the manifest's account and device")]
    NoDeviceCut,
    #[error("the manifest holds another number of digests than its cut")]
    Count,
    #[error("the manifest's digests are not in ascending order")]
    Order,
    #[error("the manifest repeats a digest")]
    Repeat,
    #[error("the manifest does not hash to its cut's manifest hash")]
    Hash,
}

/// Checks that `digests` are in ascending byte order with no repeats.
pub(crate) fn check_order(digests: &[EnvelopeDigest]) -> Result<(), InvalidManifest> {
    for pair in digests.windows(2) {
        if pair[0] == pair[1] {
            return Err(InvalidManifest::Repeat);
        }
        if pair[0] > pair[1] {
            return Err(InvalidManifest::Order);
        }
    }
    Ok(())
}

/// The `manifest_hash` of the manifest `digests` for `owner`'s project
/// `stream` at `epoch`. The digests are hashed as given; check their order
/// first.
pub fn manifest_hash(
    owner: SyncAccountId,
    stream: StreamId,
    epoch: u32,
    digests: &[EnvelopeDigest],
) -> ManifestHash {
    let hash = Sha256::new()
        .chain_update(b"tracker/v1/cut-manifest")
        .chain_update(owner.as_bytes())
        .chain_update(stream.as_bytes())
        .chain_update(epoch.to_be_bytes());
    finish(hash, digests)
}

/// The `manifest_hash` of the device manifest `digests` of `account`'s removed
/// device `device`. The digests are hashed as given; check their order first.
pub fn device_manifest_hash(
    account: SyncAccountId,
    device: DeviceId,
    digests: &[EnvelopeDigest],
) -> ManifestHash {
    let hash = Sha256::new()
        .chain_update(b"tracker/v1/device-manifest")
        .chain_update(account.as_bytes())
        .chain_update(device.as_bytes());
    finish(hash, digests)
}

/// The `manifest_hash` of the device cut manifest `digests` in `owner`'s
/// project `stream`, for `account`'s removed device `device`. The digests are
/// hashed as given; check their order first.
pub fn device_cut_manifest_hash(
    owner: SyncAccountId,
    stream: StreamId,
    account: SyncAccountId,
    device: DeviceId,
    digests: &[EnvelopeDigest],
) -> ManifestHash {
    let hash = Sha256::new()
        .chain_update(b"tracker/v1/device-cut-manifest")
        .chain_update(owner.as_bytes())
        .chain_update(stream.as_bytes())
        .chain_update(account.as_bytes())
        .chain_update(device.as_bytes());
    finish(hash, digests)
}

/// Appends `count_be[8] || manifest`, which every manifest hash ends with.
fn finish(mut hash: Sha256, digests: &[EnvelopeDigest]) -> ManifestHash {
    hash.update((digests.len() as u64).to_be_bytes());
    for digest in digests {
        hash.update(digest.as_bytes());
    }
    ManifestHash::from_bytes(hash.finalize().into())
}

/// A whole manifest, as the owner's device or a member's repair puts it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct CutManifest {
    pub v: u32,
    pub owner: SyncAccountId,
    /// The project stream.
    pub stream: StreamId,
    /// The closed epoch.
    pub epoch: u32,
    /// In ascending order, with no repeats. The relay bounds their number.
    pub digests: Vec<EnvelopeDigest>,
}

fn check_cut_manifest(manifest: &CutManifest) -> Result<(), &'static str> {
    if manifest.epoch == 0 {
        return Err("a cut manifest's epoch must be positive");
    }
    check_order(&manifest.digests)
        .map_err(|_| "a cut manifest's digests must be ascending, with no repeats")
}

impl CutManifest {
    /// The manifest's hash, which the cut record must name.
    pub fn hash(&self) -> Result<ManifestHash, UnsupportedVersion> {
        if self.v != VERSION {
            return Err(UnsupportedVersion(self.v));
        }
        Ok(manifest_hash(
            self.owner,
            self.stream,
            self.epoch,
            &self.digests,
        ))
    }
}

/// One page of a stored manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct CutPage {
    pub epoch: u32,
    /// The number of digests in the whole manifest.
    pub count: u64,
    pub digests: Vec<EnvelopeDigest>,
    /// The number of digests received with this page, to ask for the next
    /// one; `None` after the last.
    #[serde(deserialize_with = "nullable")]
    pub next_after: Option<u64>,
}

/// A whole device manifest, as the removing device or a repair puts it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct DeviceManifest {
    pub v: u32,
    pub account: SyncAccountId,
    /// The removed device.
    pub device: DeviceId,
    /// In ascending order, with no repeats. The relay bounds their number.
    pub digests: Vec<EnvelopeDigest>,
}

fn check_device_manifest(manifest: &DeviceManifest) -> Result<(), &'static str> {
    check_order(&manifest.digests)
        .map_err(|_| "a device manifest's digests must be ascending, with no repeats")
}

impl DeviceManifest {
    /// The manifest's hash, which the device list's removal record must name.
    pub fn hash(&self) -> Result<ManifestHash, UnsupportedVersion> {
        if self.v != VERSION {
            return Err(UnsupportedVersion(self.v));
        }
        Ok(device_manifest_hash(
            self.account,
            self.device,
            &self.digests,
        ))
    }
}

/// A whole device cut manifest, as the owner's device or a member's repair
/// puts it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct DeviceCutManifest {
    pub v: u32,
    pub owner: SyncAccountId,
    /// The project stream.
    pub stream: StreamId,
    /// The account whose device was removed.
    pub account: SyncAccountId,
    /// The removed device.
    pub device: DeviceId,
    /// In ascending order, with no repeats. The relay bounds their number.
    pub digests: Vec<EnvelopeDigest>,
}

fn check_device_cut_manifest(manifest: &DeviceCutManifest) -> Result<(), &'static str> {
    check_order(&manifest.digests)
        .map_err(|_| "a device cut manifest's digests must be ascending, with no repeats")
}

impl DeviceCutManifest {
    /// The manifest's hash, which the roster's device cut record must name.
    pub fn hash(&self) -> Result<ManifestHash, UnsupportedVersion> {
        if self.v != VERSION {
            return Err(UnsupportedVersion(self.v));
        }
        Ok(device_cut_manifest_hash(
            self.owner,
            self.stream,
            self.account,
            self.device,
            &self.digests,
        ))
    }
}

/// One page of a stored device manifest or device cut manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct DigestPage {
    /// The number of digests in the whole manifest.
    pub count: u64,
    pub digests: Vec<EnvelopeDigest>,
    /// The number of digests received with this page, to ask for the next
    /// one; `None` after the last.
    #[serde(deserialize_with = "nullable")]
    pub next_after: Option<u64>,
}

json_objects! {
    CutManifest(check_cut_manifest),
    CutPage,
    DeviceManifest(check_device_manifest),
    DeviceCutManifest(check_device_cut_manifest),
    DigestPage,
}
