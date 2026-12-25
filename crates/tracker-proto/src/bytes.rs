//! Fixed and variable-length byte values on the wire, as canonical unpadded
//! base64url: keys, signatures, nonces and ciphertext.

use std::borrow::Cow;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use sha2::{Digest, Sha256};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum InvalidBytes {
    #[error("value is not canonical unpadded base64url")]
    Encoding,
    #[error("value has the wrong length")]
    Length,
}

/// The engine rejects padding, whitespace and nonzero pad bits, so each value
/// has exactly one encoding.
fn decode(text: &str) -> Result<Vec<u8>, InvalidBytes> {
    URL_SAFE_NO_PAD
        .decode(text)
        .map_err(|_| InvalidBytes::Encoding)
}

macro_rules! byte_string {
    ($(#[$meta:meta])* $name:ident, $length:literal) => {
        $(#[$meta])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name([u8; $length]);

        impl $name {
            pub const fn from_bytes(bytes: [u8; $length]) -> Self {
                Self(bytes)
            }

            pub const fn as_bytes(&self) -> &[u8; $length] {
                &self.0
            }

            pub fn to_base64url(&self) -> String {
                URL_SAFE_NO_PAD.encode(self.0)
            }
        }

        impl std::str::FromStr for $name {
            type Err = InvalidBytes;

            fn from_str(text: &str) -> Result<Self, Self::Err> {
                decode(text)?
                    .try_into()
                    .map(Self)
                    .map_err(|_| InvalidBytes::Length)
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(&self.to_base64url())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                Cow::<'de, str>::deserialize(deserializer)?
                    .parse()
                    .map_err(de::Error::custom)
            }
        }
    };
}

/// A byte string that may appear in output.
macro_rules! public_bytes {
    ($($(#[$meta:meta])* $name:ident: $length:literal;)*) => {$(
        byte_string!($(#[$meta])* $name, $length);

        impl std::fmt::Display for $name {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(&self.to_base64url())
            }
        }

        impl std::fmt::Debug for $name {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(formatter, "{}({self})", stringify!($name))
            }
        }
    )*};
}

/// A byte string that must not reach logs or error messages.
macro_rules! credential_bytes {
    ($($(#[$meta:meta])* $name:ident: $length:literal;)*) => {$(
        byte_string!($(#[$meta])* $name, $length);

        impl std::fmt::Debug for $name {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(concat!(stringify!($name), "(redacted)"))
            }
        }
    )*};
}

public_bytes! {
    /// The relay account: the SHA-256 digest of [`AccountKey`]. It is not the
    /// local `AccountId` (ADR 0004).
    SyncAccountId: 32;
    StreamId: 32;
    /// The opaque operation ID that the relay sees, not the local `OpId`.
    WireOpId: 32;
    DeviceId: 16;
    /// A device's Ed25519 public key.
    DeviceKey: 32;
    /// An account's Ed25519 public key.
    AccountKey: 32;
    /// The account's signature over a device certificate frame.
    Certificate: 64;
    /// A device's signature over an envelope signature frame.
    EnvelopeSignature: 64;
    Challenge: 32;
    /// The random person ID of an account, as in its keyring and ops.
    PersonId: 16;
    InvitationId: 32;
    /// The SHA-256 of a roster entry frame and its signature: the next entry's
    /// `prev`.
    RosterHash: 32;
    /// A device's signature over a key bundle frame.
    BundleSignature: 64;
    /// An owner's device's signature over a roster entry frame.
    RosterSignature: 64;
    /// A device's signature over an invitation signature frame.
    InvitationSignature: 64;
    KeyUpdateId: 32;
    /// A device's signature over a key update signature frame.
    KeyUpdateSignature: 64;
    /// `SHA256(kem_public)`: names the bundle key that a key update is sealed
    /// to.
    KemKeyHash: 32;
    /// The digest of one envelope, as a cut manifest lists it.
    EnvelopeDigest: 32;
    /// The hash of a manifest of envelope digests: of a cut manifest, which a
    /// roster cut record signs, of a device manifest, which a device list
    /// removal record signs, or of a device cut manifest, which a roster
    /// device cut record signs.
    ManifestHash: 32;
    /// The SHA-256 of a device list entry frame and its signature: the next
    /// entry's `prev`.
    DeviceListHash: 32;
    /// The signature of a device list entry frame, by the account key or by
    /// the device that the record names.
    DeviceListSignature: 64;
    /// A keyring generation's `key_check`, which a device list generation
    /// record carries.
    KeyCheck: 32;
}

credential_bytes! {
    /// A device's signature over an authentication proof frame.
    Proof: 64;
    InviteCode: 32;
    SessionToken: 32;
}

/// A 24-byte nonce, then sealed data that ends with a 16-byte tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ciphertext(Vec<u8>);

impl Ciphertext {
    const MIN_LENGTH: usize = 24 + 16;

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }
}

impl TryFrom<Vec<u8>> for Ciphertext {
    type Error = InvalidBytes;

    fn try_from(bytes: Vec<u8>) -> Result<Self, Self::Error> {
        if bytes.len() < Self::MIN_LENGTH {
            return Err(InvalidBytes::Length);
        }
        Ok(Self(bytes))
    }
}

impl Serialize for Ciphertext {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&URL_SAFE_NO_PAD.encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for Ciphertext {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = Cow::<'de, str>::deserialize(deserializer)?;
        decode(&text)
            .and_then(Self::try_from)
            .map_err(de::Error::custom)
    }
}

/// A byte string whose decoded length lies within bounds.
macro_rules! bounded_bytes {
    ($($(#[$meta:meta])* $name:ident: $min:literal..=$max:literal;)*) => {$(
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct $name(pub(crate) Vec<u8>);

        impl $name {
            pub const MAX_LENGTH: usize = $max;

            pub fn as_bytes(&self) -> &[u8] {
                &self.0
            }

            pub fn into_bytes(self) -> Vec<u8> {
                self.0
            }
        }

        impl TryFrom<Vec<u8>> for $name {
            type Error = InvalidBytes;

            fn try_from(bytes: Vec<u8>) -> Result<Self, Self::Error> {
                if !($min..=$max).contains(&bytes.len()) {
                    return Err(InvalidBytes::Length);
                }
                Ok(Self(bytes))
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(&URL_SAFE_NO_PAD.encode(&self.0))
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let text = Cow::<'de, str>::deserialize(deserializer)?;
                decode(&text)
                    .and_then(Self::try_from)
                    .map_err(de::Error::custom)
            }
        }
    )*};
}

bounded_bytes! {
    /// A public encryption key in a key bundle. Its `alg` may require an exact
    /// length; see [`KemAlg`](crate::KemAlg).
    KemPublicKey: 1..=4096;
    /// A key encapsulation in an invitation. Its `alg` may require an exact
    /// length; see [`KemAlg`](crate::KemAlg).
    KemCiphertext: 1..=4096;
    /// A roster entry's `record`: a type byte and a body, kept undecoded so
    /// that an unknown type can be reported as the specification says.
    RosterRecordBytes: 1..=256;
    /// A device list entry's `record`, kept undecoded for the same reason.
    DeviceListRecordBytes: 1..=256;
}

impl AccountKey {
    /// `SHA256(account_key)`, the account that this key names.
    pub fn sync_account_id(&self) -> SyncAccountId {
        SyncAccountId(Sha256::digest(self.0).into())
    }
}

impl KemPublicKey {
    /// `SHA256(kem_public)`, the `kem_key` of a key update sealed to this key.
    pub fn hash(&self) -> KemKeyHash {
        KemKeyHash(Sha256::digest(&self.0).into())
    }
}
