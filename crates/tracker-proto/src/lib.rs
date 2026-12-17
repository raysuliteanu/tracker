//! Wire types for sync, and the public byte frames that devices sign and
//! authenticate. See `docs/sync-wire-protocol.md` and `docs/sync-encryption.md`.
//!
//! The frames contain no secrets. The client and the relay share these encoders,
//! so the relay needs no encryption code.

mod bytes;
mod frame;
mod json;
mod message;
mod origin;
mod sequence;

pub use bytes::{
    AccountKey, Certificate, Challenge, Ciphertext, DeviceId, DeviceKey, EnvelopeSignature,
    InvalidBytes, InviteCode, Proof, SessionToken, StreamId, SyncAccountId, WireOpId,
};
pub use frame::{AuthProof, EnvelopeHeader, UnsupportedVersion, device_certificate_frame};
pub use json::{JsonError, from_json};
pub use message::{
    Account, Action, ChallengeRequest, ChallengeResponse, CreateAccount, Device, DeviceList, Entry,
    Envelope, Error, ErrorCode, Info, JoinDevice, Pull, Push, PushResult, Session, SessionRequest,
    Stream, StreamKind, StreamList,
};
pub use origin::{InvalidOrigin, Origin};
pub use sequence::{InvalidSequence, Sequence};

/// The only protocol and envelope version that this crate implements.
pub const VERSION: u32 = 1;
