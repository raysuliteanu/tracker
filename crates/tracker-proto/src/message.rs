//! Request and response objects. Requests and envelopes reject unknown fields.
//! Responses ignore them, so a relay can add information within v1.

use serde::{Deserialize, Deserializer, Serialize};

use crate::{
    AccountKey, Certificate, Challenge, Ciphertext, DeviceId, DeviceKey, EnvelopeSignature,
    InviteCode, Proof, Sequence, SessionToken, StreamId, SyncAccountId, WireOpId,
};

/// Completes `#[serde(remote = "Self")]`. A derived `Deserialize` also accepts an
/// array of field values, which the protocol does not allow.
macro_rules! json_objects {
    ($($name:ident $(($check:path))?),* $(,)?) => {$(
        impl ::serde::Serialize for $name {
            fn serialize<S: ::serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                Self::serialize(self, serializer)
            }
        }

        impl<'de> ::serde::Deserialize<'de> for $name {
            fn deserialize<D: ::serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                struct ObjectVisitor;

                impl<'de> ::serde::de::Visitor<'de> for ObjectVisitor {
                    type Value = $name;

                    fn expecting(&self, formatter: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                        formatter.write_str(concat!("a ", stringify!($name), " object"))
                    }

                    fn visit_map<A: ::serde::de::MapAccess<'de>>(
                        self,
                        fields: A,
                    ) -> Result<Self::Value, A::Error> {
                        let object = $name::deserialize(
                            ::serde::de::value::MapAccessDeserializer::new(fields),
                        )?;
                        $($check(&object).map_err(<A::Error as ::serde::de::Error>::custom)?;)?
                        Ok(object)
                    }
                }

                deserializer.deserialize_map(ObjectVisitor)
            }
        }
    )*};
}

pub(crate) use json_objects;

json_objects! {
    Envelope,
    ChallengeRequest,
    ChallengeResponse,
    CreateAccount,
    JoinDevice,
    SessionRequest,
    Account,
    Session,
    Info,
    Device,
    DeviceList,
    Stream(check_stream),
    StreamList,
    Push(check_push),
    PushResult,
    Entry(check_entry),
    Pull,
    Error,
    StrictDevice,
    DeviceRecord,
}

/// For a field that may be absent but not `null`.
pub(crate) fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

fn is_false(value: &bool) -> bool {
    !value
}

/// For a field that may be `null` but not absent. Serde treats a plain `Option`
/// field as optional; naming any function here makes it required.
pub(crate) fn nullable<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    Option::deserialize(deserializer)
}

/// One encrypted record. Get the signed fields through [`Envelope::header`],
/// which checks `v`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct Envelope {
    pub v: u32,
    pub stream: StreamId,
    pub op_id: WireOpId,
    pub key_epoch: u32,
    pub device: DeviceId,
    pub ciphertext: Ciphertext,
    pub sig: EnvelopeSignature,
}

/// What a challenge may be used for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Create,
    Join,
    Session,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct ChallengeRequest {
    pub action: Action,
    pub account_id: SyncAccountId,
    pub device_id: DeviceId,
    pub device_key: DeviceKey,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct ChallengeResponse {
    pub challenge: Challenge,
    /// Seconds.
    pub expires_in: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct CreateAccount {
    pub challenge: Challenge,
    pub proof: Proof,
    pub account_key: AccountKey,
    pub certificate: Certificate,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub invite_code: Option<InviteCode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct JoinDevice {
    pub challenge: Challenge,
    pub proof: Proof,
    pub certificate: Certificate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct SessionRequest {
    pub challenge: Challenge,
    pub proof: Proof,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct Account {
    pub account_id: SyncAccountId,
    pub keyring_stream: StreamId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct Session {
    pub token: SessionToken,
    /// Seconds.
    pub expires_in: u64,
}

/// What the relay accepts. It is advisory and not authenticated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct Info {
    pub versions: Vec<u32>,
    pub invite_required: bool,
    pub max_ciphertext_bytes: u64,
    pub max_batch_envelopes: u64,
    pub max_batch_bytes: u64,
    /// Whether the relay serves the sharing routes. Absent means `false`, so
    /// it is written only when `true`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub sharing: bool,
    /// Whether the relay enforces the removal of members. Absent means
    /// `false`, so it is written only when `true`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub removal: bool,
    /// The most digests a cut manifest may hold.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub max_cut_digests: Option<u64>,
    /// Whether the relay keeps device lists, so that a device can be removed.
    /// Absent means `false`, so it is written only when `true`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub device_list: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct Device {
    pub device_id: DeviceId,
    pub device_key: DeviceKey,
    pub certificate: Certificate,
}

/// A [`Device`] inside an object that rejects unknown fields, which then holds
/// for the device's fields too.
#[derive(Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
struct StrictDevice {
    device_id: DeviceId,
    device_key: DeviceKey,
    certificate: Certificate,
}

pub(crate) mod strict_device {
    use serde::{Deserializer, Serialize, Serializer};

    use super::{Device, StrictDevice};

    pub(crate) fn serialize<S: Serializer>(
        device: &Device,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        device.serialize(serializer)
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Device, D::Error> {
        let StrictDevice {
            device_id,
            device_key,
            certificate,
        } = StrictDevice::deserialize(deserializer)?;
        Ok(Device {
            device_id,
            device_key,
            certificate,
        })
    }
}

/// A device of another account to register, for repair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct DeviceRecord {
    #[serde(with = "strict_device")]
    pub device: Device,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct DeviceList {
    pub devices: Vec<Device>,
    #[serde(deserialize_with = "nullable")]
    pub next_after: Option<DeviceId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamKind {
    Keyring,
    Project,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct Stream {
    pub id: StreamId,
    pub head: Sequence,
    /// The entry at `head`, or `None` for an empty stream.
    #[serde(deserialize_with = "nullable")]
    pub head_op: Option<WireOpId>,
    pub kind: StreamKind,
}

fn check_stream(stream: &Stream) -> Result<(), &'static str> {
    if (stream.head == Sequence::ZERO) != stream.head_op.is_none() {
        return Err("head_op must be null exactly when head is \"0\"");
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct StreamList {
    pub streams: Vec<Stream>,
    #[serde(deserialize_with = "nullable")]
    pub next_after: Option<StreamId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct Push {
    pub envelopes: Vec<Envelope>,
    /// Required for a keyring push, which holds one envelope, and forbidden for
    /// a project push. Only the relay knows which of the two a request is.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub if_head: Option<Sequence>,
}

fn check_push(push: &Push) -> Result<(), &'static str> {
    if push.envelopes.is_empty() {
        return Err("a push needs at least one envelope");
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct PushResult {
    /// One entry for each pushed envelope, in request order.
    pub entries: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct Entry {
    pub seq: Sequence,
    pub envelope: Envelope,
}

fn check_entry(entry: &Entry) -> Result<(), &'static str> {
    if entry.seq == Sequence::ZERO {
        return Err("an entry's seq must be positive");
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct Pull {
    pub head: Sequence,
    pub entries: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct Error {
    pub code: ErrorCode,
    /// The position of the offending envelope in a push.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub index: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidRequest,
    UnsupportedVersion,
    InvalidProof,
    InvalidToken,
    InvalidInvite,
    InvalidEnvelope,
    QuotaExceeded,
    NotFound,
    IdentityConflict,
    HeadChanged,
    InvalidCursor,
    SequenceExhausted,
    TooLarge,
    RateLimited,
    Unavailable,
    /// The account's device list removed or retired the bearer's device.
    DeviceRemoved,
    /// The account has a device list that does not hold the bearer's device.
    DeviceNotListed,
}
