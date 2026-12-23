//! Key updates: the sealed message in which an owner gives a current member a
//! project's content key for a new epoch. See "Key updates" in
//! `docs/sync-encryption.md`.

use serde::{Deserialize, Serialize};

use crate::{
    Ciphertext, DeviceId, KemAlg, KemCiphertext, KemKeyHash, KeyUpdateId, KeyUpdateSignature,
    StreamId, SyncAccountId, UnsupportedVersion, VERSION,
    message::{json_objects, nullable},
};

/// One sealed key update. Get the signed fields through
/// [`KeyUpdate::header`], which checks `v`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct KeyUpdate {
    pub v: u32,
    pub id: KeyUpdateId,
    /// The sending account, which owns the project.
    pub from: SyncAccountId,
    /// The member that receives the key.
    pub to: SyncAccountId,
    /// The project stream.
    pub stream: StreamId,
    /// The epoch of the key it carries.
    pub epoch: u32,
    pub alg: KemAlg,
    /// The hash of the bundle key it is sealed to.
    pub kem_key: KemKeyHash,
    /// The sender's device that signs the key update.
    pub device: DeviceId,
    pub kem_ct: KemCiphertext,
    pub ciphertext: Ciphertext,
    pub sig: KeyUpdateSignature,
}

fn check_key_update(update: &KeyUpdate) -> Result<(), &'static str> {
    if update.epoch == 0 {
        return Err("a key update's epoch must be positive");
    }
    if update
        .alg
        .ciphertext_length()
        .is_some_and(|length| length != update.kem_ct.as_bytes().len())
    {
        return Err("kem_ct has the wrong length for its alg");
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct KeyUpdates {
    pub updates: Vec<KeyUpdate>,
    #[serde(deserialize_with = "nullable")]
    pub next_after: Option<KeyUpdateId>,
}

json_objects! {
    KeyUpdate(check_key_update),
    KeyUpdates,
}

/// The fields that bind a key update to its sender, recipient, project, key
/// and epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyUpdateHeader {
    pub sender: SyncAccountId,
    pub recipient: SyncAccountId,
    pub stream: StreamId,
    pub id: KeyUpdateId,
    pub alg: KemAlg,
    pub kem_key: KemKeyHash,
    /// The sender's device that signs the key update.
    pub device: DeviceId,
    pub epoch: u32,
}

impl KeyUpdateHeader {
    /// The HKDF-Expand info that derives the key update's key.
    pub fn key_info(&self) -> Vec<u8> {
        self.frame(b"tracker/v1/key-update-aead", &[])
    }

    /// The associated data for sealing and opening the ciphertext.
    pub fn aad(&self, kem_ct: &KemCiphertext) -> Vec<u8> {
        self.frame(b"tracker/v1/key-update-aad", kem_ct.as_bytes())
    }

    /// The bytes that the sender's device signs.
    pub fn signature_frame(&self, kem_ct: &KemCiphertext, ciphertext: &Ciphertext) -> Vec<u8> {
        let kem_ct = kem_ct.as_bytes();
        // A key encapsulation is at most 4096 bytes, so its length fits.
        let kem_ct_length = kem_ct.len() as u16;
        self.frame(
            b"tracker/v1/key-update-sig",
            &[&kem_ct_length.to_be_bytes(), kem_ct, ciphertext.as_bytes()].concat(),
        )
    }

    fn frame(&self, label: &[u8], suffix: &[u8]) -> Vec<u8> {
        [
            label,
            self.sender.as_bytes(),
            self.recipient.as_bytes(),
            self.stream.as_bytes(),
            self.id.as_bytes(),
            &[self.alg.get()],
            self.kem_key.as_bytes(),
            self.device.as_bytes(),
            &self.epoch.to_be_bytes(),
            suffix,
        ]
        .concat()
    }
}

impl KeyUpdate {
    /// Returns the header to verify and open this key update with. This is
    /// the only way to get one from a key update, so an unknown version cannot
    /// be used by mistake.
    pub fn header(&self) -> Result<KeyUpdateHeader, UnsupportedVersion> {
        if self.v != VERSION {
            return Err(UnsupportedVersion(self.v));
        }
        Ok(KeyUpdateHeader {
            sender: self.from,
            recipient: self.to,
            stream: self.stream,
            id: self.id,
            alg: self.alg,
            kem_key: self.kem_key,
            device: self.device,
            epoch: self.epoch,
        })
    }
}
