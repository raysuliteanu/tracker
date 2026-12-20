//! Stream sequence numbers: the position the relay gives each entry, as
//! decimal text on the wire.

use std::{borrow::Cow, fmt, str::FromStr};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use thiserror::Error;

/// A stream sequence, cursor or head. It travels as a canonical decimal string,
/// because some clients hold JSON numbers as IEEE doubles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Sequence(u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("sequence is not a canonical decimal string from 0 to 9223372036854775807")]
pub struct InvalidSequence;

impl Sequence {
    /// The head of an empty stream, and the cursor before the first entry.
    pub const ZERO: Self = Self(0);
    const MAX: u64 = i64::MAX as u64;

    pub const fn new(value: u64) -> Option<Self> {
        if value > Self::MAX {
            return None;
        }
        Some(Self(value))
    }

    pub const fn get(self) -> u64 {
        self.0
    }

    /// The following sequence, or `None` when the stream is exhausted.
    pub const fn next(self) -> Option<Self> {
        Self::new(self.0 + 1)
    }
}

impl fmt::Display for Sequence {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl FromStr for Sequence {
    type Err = InvalidSequence;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let sequence = text
            .parse()
            .ok()
            .and_then(Self::new)
            .ok_or(InvalidSequence)?;
        // Integer parsing also accepts a sign and leading zeros.
        if sequence.to_string() != text {
            return Err(InvalidSequence);
        }
        Ok(sequence)
    }
}

impl Serialize for Sequence {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Sequence {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Cow::<'de, str>::deserialize(deserializer)?
            .parse()
            .map_err(de::Error::custom)
    }
}
