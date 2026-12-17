use std::str::FromStr;

use thiserror::Error;
use url::Url;

/// The canonical ASCII HTTPS origin of a relay. Both sides take it from their
/// own configuration, never from a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error(
    "relay origin must look like https://host or https://host:port, in lowercase ASCII, \
     without the default port, a path or a trailing slash"
)]
pub struct InvalidOrigin;

impl Origin {
    const MAX_LENGTH: usize = 512;

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for Origin {
    type Err = InvalidOrigin;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let url = Url::parse(text).map_err(|_| InvalidOrigin)?;
        let canonical = url.origin().ascii_serialization();
        if url.scheme() != "https" || canonical != text || text.len() > Self::MAX_LENGTH {
            return Err(InvalidOrigin);
        }
        Ok(Self(canonical))
    }
}
