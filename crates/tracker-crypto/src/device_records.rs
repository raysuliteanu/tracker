//! Keyring record type 09, the person's name for a device
//! (docs/sync-encryption.md, "Device names").
//!
//! [`KeyringRecord`] still decodes this type as `Unknown`, as an earlier
//! reader does; [`DeviceNameRecord::decode`] reads such a kept record. Which
//! of several names for a device decides (the latest in keyring order) is for
//! the keyring's reader.
//!
//! [`KeyringRecord`]: crate::KeyringRecord

use zeroize::Zeroizing;

use crate::KeyringError;

const DEVICE_NAME: u8 = 0x09;
const MAX_NAME_BYTES: usize = 64;

/// `09`: `device_id[16] || name_len[1] || name`. The relay never sees it, so
/// a name is kept only in the keyring.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceNameRecord {
    device_id: [u8; 16],
    name: String,
}

impl DeviceNameRecord {
    /// `None` unless `name` has 1 to 64 bytes and no control characters.
    pub fn new(device_id: [u8; 16], name: String) -> Option<Self> {
        valid_name(&name).then_some(Self { device_id, name })
    }

    pub fn device_id(&self) -> [u8; 16] {
        self.device_id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// The keyring plaintext, `record_type[1] || body`.
    #[expect(clippy::expect_used, reason = "`new` admits at most 64 bytes")]
    pub fn encode(&self) -> Zeroizing<Vec<u8>> {
        let length = u8::try_from(self.name.len()).expect("at most 64 bytes");
        let mut bytes = Zeroizing::new(vec![DEVICE_NAME]);
        bytes.extend_from_slice(&self.device_id);
        bytes.push(length);
        bytes.extend_from_slice(self.name.as_bytes());
        bytes
    }

    /// Reads the body of a keyring record, such as a kept
    /// `KeyringRecord::Unknown`. Returns `None` for another type; a type `09`
    /// with a malformed body or an invalid name is an error, which stops
    /// sync, as for the other known types.
    pub fn decode(record_type: u8, body: &[u8]) -> Result<Option<Self>, KeyringError> {
        if record_type != DEVICE_NAME {
            return Ok(None);
        }
        let (device_id, rest) = body
            .split_first_chunk::<16>()
            .ok_or(KeyringError::Malformed)?;
        let (&length, name) = rest.split_first().ok_or(KeyringError::Malformed)?;
        if name.len() != usize::from(length) {
            return Err(KeyringError::Malformed);
        }
        let name = std::str::from_utf8(name).map_err(|_| KeyringError::Malformed)?;
        Self::new(*device_id, name.to_owned())
            .map(Some)
            .ok_or(KeyringError::Malformed)
    }
}

fn valid_name(name: &str) -> bool {
    (1..=MAX_NAME_BYTES).contains(&name.len()) && !name.chars().any(char::is_control)
}
