//! Wire types for sync, and the public byte frames that devices sign and
//! authenticate. See `docs/sync-wire-protocol.md` and `docs/sync-encryption.md`.
//!
//! The frames contain no secrets. The client and the relay share these encoders,
//! so the relay needs no encryption code.

mod bundle;
mod bytes;
mod cut;
mod device_list;
mod device_list_chain;
mod frame;
mod invitation;
mod json;
mod key_update;
mod message;
mod origin;
mod roster;
mod roster_chain;
mod sequence;
mod share_code;

pub use bundle::{BundleKey, BundleKeys, InvalidAlg, InvalidKeyBundle, KemAlg, KeyBundle};
pub use bytes::{
    AccountKey, BundleSignature, Certificate, Challenge, Ciphertext, DeviceId, DeviceKey,
    DeviceListHash, DeviceListRecordBytes, DeviceListSignature, EnvelopeDigest, EnvelopeSignature,
    InvalidBytes, InvitationId, InvitationSignature, InviteCode, KemCiphertext, KemKeyHash,
    KemPublicKey, KeyCheck, KeyUpdateId, KeyUpdateSignature, ManifestHash, PersonId, Proof,
    RosterHash, RosterRecordBytes, RosterSignature, SessionToken, StreamId, SyncAccountId,
    WireOpId,
};
pub use cut::{
    CutManifest, CutPage, DeviceCutManifest, DeviceManifest, DigestPage, InvalidManifest,
    device_cut_manifest_hash, device_manifest_hash, manifest_hash,
};
pub use device_list::{
    DeviceListEntry, DeviceListPull, DeviceListPush, DeviceListRecord, DeviceListSigner,
    InvalidDeviceListRecord,
};
pub use device_list_chain::{
    DeviceListChain, DeviceListChange, DeviceListKey, DeviceListSigners, DeviceRemoval,
    DeviceState, InvalidDeviceListEntry, ListedDevice,
};
pub use frame::{AuthProof, EnvelopeHeader, UnsupportedVersion, device_certificate_frame};
pub use invitation::{Invitation, InvitationHeader, Mailbox};
pub use json::{JsonError, from_json};
pub use key_update::{KeyUpdate, KeyUpdateHeader, KeyUpdates};
pub use message::{
    Account, Action, ChallengeRequest, ChallengeResponse, CreateAccount, Device, DeviceList,
    DeviceRecord, Entry, Envelope, Error, ErrorCode, Info, JoinDevice, Pull, Push, PushResult,
    Session, SessionRequest, Stream, StreamKind, StreamList,
};
pub use origin::{InvalidOrigin, Origin};
pub use roster::{InvalidRosterRecord, RosterEntry, RosterPull, RosterPush, RosterRecord};
pub use roster_chain::{
    InvalidRosterEntry, MembershipRange, RosterAccount, RosterChain, RosterChange, RosterCut,
    RosterDeviceCut, RosterRemoval, RosterSigners,
};
pub use sequence::{InvalidSequence, Sequence};
pub use share_code::{InvalidShareCode, ShareCode};

/// The only protocol and envelope version that this crate implements.
pub const VERSION: u32 = 1;
