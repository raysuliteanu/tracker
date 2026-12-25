//! Identifier newtypes (projects, tasks, ops, devices, accounts, actors), so
//! one kind of UUID cannot be passed where another is meant.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

macro_rules! id_newtype {
    ($name:ident) => {
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
        )]
        #[serde(transparent)]
        pub struct $name(Uuid);

        impl $name {
            pub const fn from_bytes(bytes: [u8; 16]) -> Self {
                Self(Uuid::from_bytes(bytes))
            }

            pub const fn as_bytes(&self) -> &[u8; 16] {
                self.0.as_bytes()
            }

            pub const fn into_uuid(self) -> Uuid {
                self.0
            }

            pub fn to_simple_string(self) -> String {
                self.0.simple().to_string()
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                self.0.fmt(formatter)
            }
        }

        impl From<Uuid> for $name {
            fn from(value: Uuid) -> Self {
                Self(value)
            }
        }

        impl From<$name> for Uuid {
            fn from(value: $name) -> Self {
                value.0
            }
        }
    };
}

id_newtype!(ProjectId);
id_newtype!(TaskId);
id_newtype!(OpId);
id_newtype!(DeviceId);
id_newtype!(AccountId);
id_newtype!(ActorId);

impl DeviceId {
    /// The shortest start of each ID, of at least 8 hexadecimal digits, that
    /// no other of `ids` shares: how front ends name a device. Here so that
    /// the sync crate's messages name devices as `tracker sync devices` does.
    pub fn short_ids(ids: &[Self]) -> Vec<String> {
        let full: Vec<String> = ids.iter().map(|id| id.to_simple_string()).collect();
        full.iter()
            .map(|id| {
                let mut length = 8;
                while length < id.len()
                    && full
                        .iter()
                        .any(|other| other != id && other.starts_with(&id[..length]))
                {
                    length += 1;
                }
                id[..length].to_owned()
            })
            .collect()
    }
}

/// A sync account on a relay: the SHA-256 of its account public key. Not the
/// person ID that ops call [`AccountId`] (ADR 0004). Core keeps its own type so
/// it need not depend on the wire crate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SyncAccountId(#[serde(with = "serde_bytes")] [u8; 32]);

impl SyncAccountId {
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// The letters of this account's share code that encode the ID alone: the
    /// first 51, after `tracker-share-1-` and without dashes. People name
    /// someone by a prefix of their share code (sharing design §6.7); the
    /// whole code, with its check, is `ShareCode` in `tracker-proto`, which
    /// core does not depend on. A test in `tracker-sync` keeps the two in step.
    pub fn share_code_letters(&self) -> String {
        const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
        let mut letters = String::with_capacity(51);
        let (mut bits, mut held) = (0u32, 0);
        for byte in self.0 {
            bits = (bits << 8) | u32::from(byte);
            held += 8;
            while held >= 5 {
                held -= 5;
                letters.push(char::from(ALPHABET[((bits >> held) & 31) as usize]));
            }
        }
        letters
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Debug;

    use serde::{Serialize, de::DeserializeOwned};

    use super::{AccountId, ActorId, DeviceId, OpId, ProjectId, TaskId};

    fn assert_cbor_round_trip<T>(value: &T)
    where
        T: Debug + Eq + Serialize + DeserializeOwned,
    {
        let mut encoded = Vec::new();
        ciborium::ser::into_writer(value, &mut encoded).expect("ID should encode as CBOR");
        let decoded: T = ciborium::de::from_reader(encoded.as_slice())
            .expect("ID should decode from its CBOR representation");
        assert_eq!(&decoded, value);
    }

    #[test]
    fn ids_round_trip_through_cbor() {
        let bytes = [0x42; 16];

        assert_cbor_round_trip(&ProjectId::from_bytes(bytes));
        assert_cbor_round_trip(&TaskId::from_bytes(bytes));
        assert_cbor_round_trip(&OpId::from_bytes(bytes));
        assert_cbor_round_trip(&DeviceId::from_bytes(bytes));
        assert_cbor_round_trip(&AccountId::from_bytes(bytes));
        assert_cbor_round_trip(&ActorId::from_bytes(bytes));
    }
}
