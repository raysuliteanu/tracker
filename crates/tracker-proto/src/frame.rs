//! Byte frames. Fields have fixed lengths, or a length prefix, and integers are
//! big endian. Each frame starts with its own versioned label, so a signature
//! for one purpose is never valid for another.

use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::{
    Action, Challenge, Ciphertext, DeviceId, DeviceKey, Envelope, EnvelopeDigest,
    EnvelopeSignature, Origin, StreamId, SyncAccountId, VERSION, WireOpId,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("envelope version {0} is not supported")]
pub struct UnsupportedVersion(pub u32);

/// The fields that bind an envelope's contents to their place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnvelopeHeader {
    /// The account that owns the stream.
    pub account: SyncAccountId,
    pub stream: StreamId,
    pub op_id: WireOpId,
    pub key_epoch: u32,
    /// The device that signs the upload, which may not have created the op.
    pub device: DeviceId,
}

impl EnvelopeHeader {
    /// The associated data for sealing and opening the ciphertext.
    pub fn aad(&self) -> Vec<u8> {
        self.frame(b"tracker/v1/envelope-aad", &[])
    }

    /// The bytes that the uploading device signs.
    pub fn signature_frame(&self, ciphertext: &Ciphertext) -> Vec<u8> {
        self.frame(b"tracker/v1/envelope-sig", ciphertext.as_bytes())
    }

    /// The `envelope_digest` that a cut manifest lists for the envelope with
    /// this header, `ciphertext` and `sig`.
    pub fn digest(&self, ciphertext: &Ciphertext, sig: &EnvelopeSignature) -> EnvelopeDigest {
        let ciphertext = ciphertext.as_bytes();
        // An envelope is bounded by the relay's limits, far below 4 GiB, so
        // its length fits.
        let ciphertext_length = ciphertext.len() as u32;
        let frame = self.frame(
            b"tracker/v1/envelope-digest",
            &[&ciphertext_length.to_be_bytes(), ciphertext, sig.as_bytes()].concat(),
        );
        EnvelopeDigest::from_bytes(Sha256::digest(frame).into())
    }

    fn frame(&self, label: &[u8], suffix: &[u8]) -> Vec<u8> {
        [
            label,
            self.account.as_bytes(),
            self.stream.as_bytes(),
            self.op_id.as_bytes(),
            &self.key_epoch.to_be_bytes(),
            self.device.as_bytes(),
            suffix,
        ]
        .concat()
    }
}

impl Envelope {
    /// Returns the header to verify and open this envelope with. This is the
    /// only way to get one from an envelope, so an unknown version cannot be
    /// used by mistake.
    pub fn header(&self, account: SyncAccountId) -> Result<EnvelopeHeader, UnsupportedVersion> {
        if self.v != VERSION {
            return Err(UnsupportedVersion(self.v));
        }
        Ok(EnvelopeHeader {
            account,
            stream: self.stream,
            op_id: self.op_id,
            key_epoch: self.key_epoch,
            device: self.device,
        })
    }

    /// The digest of this envelope in the stream of `account`, as a cut
    /// manifest lists it.
    pub fn digest(&self, account: SyncAccountId) -> Result<EnvelopeDigest, UnsupportedVersion> {
        Ok(self.header(account)?.digest(&self.ciphertext, &self.sig))
    }
}

/// The bytes that the account signs to enroll a device key.
pub fn device_certificate_frame(
    account: SyncAccountId,
    device: DeviceId,
    device_key: DeviceKey,
) -> Vec<u8> {
    [
        b"tracker/v1/device-cert".as_slice(),
        account.as_bytes(),
        device.as_bytes(),
        device_key.as_bytes(),
    ]
    .concat()
}

/// What a device signs to answer a challenge.
#[derive(Debug, Clone, Copy)]
pub struct AuthProof<'a> {
    pub action: Action,
    pub origin: &'a Origin,
    pub account: SyncAccountId,
    pub device: DeviceId,
    pub device_key: DeviceKey,
    pub challenge: Challenge,
}

impl AuthProof<'_> {
    pub fn frame(&self) -> Vec<u8> {
        let action: u8 = match self.action {
            Action::Create => 1,
            Action::Join => 2,
            Action::Session => 3,
        };
        let origin = self.origin.as_str().as_bytes();
        // `Origin` is at most 512 bytes, so its length fits.
        let origin_length = origin.len() as u16;
        [
            b"tracker/v1/auth-proof".as_slice(),
            &[action],
            &origin_length.to_be_bytes(),
            origin,
            self.account.as_bytes(),
            self.device.as_bytes(),
            self.device_key.as_bytes(),
            self.challenge.as_bytes(),
        ]
        .concat()
    }
}
