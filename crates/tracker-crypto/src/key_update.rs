//! Sealing and opening key updates (docs/sync-encryption.md, "Key updates").
//!
//! A key update is built like an invitation, with its own labels. As there,
//! `tracker-proto` encodes the same header frames for the relay, and the tests
//! check both against its vectors.
//!
//! The recipient's ordered checks are split so that a caller can keep the
//! order: [`SealedKeyUpdate::new`] checks lengths and `alg` (step 1), the
//! caller compares `kem_key` and the accounts (step 1), finds the project
//! (step 2) and the sender's device (step 3),
//! [`SealedKeyUpdate::verify_signature`] needs no secret (step 3), the caller
//! checks the roster and its keyring epochs (steps 4 and 5), and
//! [`SealedKeyUpdate::open`] decapsulates, opens and checks the plaintext
//! against the header and the project (step 6).

use std::fmt;

use hkdf::Hkdf;
use sha2::Sha256;
use thiserror::Error;
use zeroize::{Zeroize, Zeroizing};

use crate::{
    DeviceSigningKey, EntropyError, InvalidSignature, KemAlgorithm, KemPublicKey, KemSeed,
    KeyEpoch, ProjectKey, SecureRandom, aead, keys::expand, sharing_records::Reader,
    verify_signature,
};

const SALT: &[u8] = b"tracker/v1/key-update";
const KEY_INFO: &[u8] = b"tracker/v1/key-update-aead";
const AAD: &[u8] = b"tracker/v1/key-update-aad";
const SIGNATURE: &[u8] = b"tracker/v1/key-update-sig";
const PLAINTEXT_VERSION: u8 = 0x01;
/// A nonce and a tag.
const MIN_CIPHERTEXT: usize = 24 + 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum KeyUpdateError {
    /// Refused before anything else; never fall back to another algorithm.
    #[error("key encapsulation algorithm {0:#04x} is not supported")]
    UnknownAlgorithm(u8),
    /// The header names another algorithm than the key or seed used.
    #[error("the key update's algorithm does not match the encryption key")]
    WrongAlgorithm,
    /// The header's `kem_key` is not the hash of the key used.
    #[error("the key update is sealed to another encryption key")]
    WrongKemKey,
    #[error("the encapsulated key has the wrong length for its algorithm")]
    KemCiphertextLength,
    #[error("the key update ciphertext is too short")]
    CiphertextLength,
    /// Not sealed to this seed with this header. No detail is given.
    #[error("the key update cannot be opened with this account's encryption key")]
    Open,
    /// The plaintext breaks a rule of the specification.
    #[error("the key update's content is malformed")]
    Malformed,
    /// The plaintext's epoch is not the header's.
    #[error("the key update's epoch does not match its header")]
    WrongEpoch,
    /// The plaintext's project is not the one the keyring maps the stream to.
    #[error("the key update is for another project")]
    WrongProject,
    #[error(transparent)]
    Entropy(#[from] EntropyError),
}

/// The fields of a key update that are sent in clear and bound to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyUpdateHeader {
    /// The project's owner.
    pub sender_account: [u8; 32],
    pub recipient_account: [u8; 32],
    pub project_stream: [u8; 32],
    /// 32 random bytes.
    pub update_id: [u8; 32],
    /// As received, so that a frame can be built for any value.
    pub alg: u8,
    /// [`KemPublicKey::hash`] of the key it is sealed to.
    pub kem_key: [u8; 32],
    /// The sender's signing device.
    pub device: [u8; 16],
    /// The epoch of the key it carries.
    pub epoch: KeyEpoch,
}

impl KeyUpdateHeader {
    pub const LEN: usize = 32 + 32 + 32 + 32 + 1 + 32 + 16 + 4;

    /// `sender_account[32] || recipient_account[32] || project_stream[32]
    /// || update_id[32] || alg[1] || kem_key[32] || device[16] || epoch_be[4]`
    pub fn to_bytes(&self) -> [u8; Self::LEN] {
        let mut bytes = [0; Self::LEN];
        let parts: [&[u8]; 8] = [
            &self.sender_account,
            &self.recipient_account,
            &self.project_stream,
            &self.update_id,
            &[self.alg],
            &self.kem_key,
            &self.device,
            &self.epoch.get().to_be_bytes(),
        ];
        let mut at = 0;
        for part in parts {
            bytes[at..at + part.len()].copy_from_slice(part);
            at += part.len();
        }
        bytes
    }

    /// The HKDF-Expand info: `"tracker/v1/key-update-aead" || header`.
    pub fn key_info(&self) -> Vec<u8> {
        [KEY_INFO, &self.to_bytes()].concat()
    }

    /// `"tracker/v1/key-update-aad" || header || kem_ct`
    pub fn aad(&self, kem_ct: &[u8]) -> Vec<u8> {
        [AAD, &self.to_bytes(), kem_ct].concat()
    }
}

/// What a key update gives a member: one epoch's content key.
pub struct KeyUpdateContent {
    pub project_id: [u8; 16],
    pub epoch: KeyEpoch,
    pub content_key: ProjectKey,
}

impl KeyUpdateContent {
    /// The plaintext: `01 || project_id[16] || epoch_be[4] || content_key[32]`.
    pub fn encode(&self) -> Zeroizing<Vec<u8>> {
        // The exact length, so that no reallocation leaves an unwiped copy.
        let mut bytes = Zeroizing::new(Vec::with_capacity(53));
        bytes.push(PLAINTEXT_VERSION);
        bytes.extend_from_slice(&self.project_id);
        bytes.extend_from_slice(&self.epoch.get().to_be_bytes());
        bytes.extend_from_slice(self.content_key.expose());
        bytes
    }

    /// Parses a plaintext strictly: version `01`, a positive epoch, exactly
    /// 53 bytes.
    pub fn decode(plaintext: &[u8]) -> Result<Self, KeyUpdateError> {
        let malformed = |_| KeyUpdateError::Malformed;
        let mut reader = Reader(plaintext);
        if reader.array::<1>().map_err(malformed)? != &[PLAINTEXT_VERSION] {
            return Err(KeyUpdateError::Malformed);
        }
        let project_id = *reader.array().map_err(malformed)?;
        let epoch = KeyEpoch::new(u32::from_be_bytes(*reader.array().map_err(malformed)?))
            .ok_or(KeyUpdateError::Malformed)?;
        let content_key = ProjectKey::from_bytes(*reader.array().map_err(malformed)?);
        reader.finish().map_err(malformed)?;
        Ok(Self {
            project_id,
            epoch,
            content_key,
        })
    }

    /// Seals the content to `recipient`. The header's `alg` and `kem_key`
    /// must be the key's, and its `epoch` the content's. Draws the
    /// encapsulation randomness, then the nonce, from `random`.
    pub fn seal(
        &self,
        header: &KeyUpdateHeader,
        recipient: &KemPublicKey,
        random: &mut impl SecureRandom,
    ) -> Result<SealedKeyUpdate, KeyUpdateError> {
        if header.alg != recipient.alg().tag() {
            return Err(KeyUpdateError::WrongAlgorithm);
        }
        if header.kem_key != recipient.hash() {
            return Err(KeyUpdateError::WrongKemKey);
        }
        if header.epoch != self.epoch {
            return Err(KeyUpdateError::WrongEpoch);
        }
        let plaintext = self.encode();
        let encapsulated = recipient.encapsulate(random)?;
        let key = update_key(encapsulated.shared_secret.expose(), header);
        let ciphertext = aead::seal(
            &key,
            &header.aad(&encapsulated.ciphertext),
            &plaintext,
            random,
        )?;
        Ok(SealedKeyUpdate {
            header: *header,
            alg: recipient.alg(),
            kem_ct: encapsulated.ciphertext,
            ciphertext,
        })
    }
}

impl fmt::Debug for KeyUpdateContent {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("KeyUpdateContent")
            .field("epoch", &self.epoch.get())
            .finish_non_exhaustive()
    }
}

/// A key update whose lengths and algorithm have been checked. It holds no
/// secret: the signature is over these bytes, and anyone may check it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedKeyUpdate {
    header: KeyUpdateHeader,
    alg: KemAlgorithm,
    kem_ct: Vec<u8>,
    ciphertext: Vec<u8>,
}

impl SealedKeyUpdate {
    /// For a received key update: `alg` is supported, `kem_ct` has its length
    /// and the ciphertext holds at least a nonce and a tag.
    pub fn new(
        header: KeyUpdateHeader,
        kem_ct: Vec<u8>,
        ciphertext: Vec<u8>,
    ) -> Result<Self, KeyUpdateError> {
        let alg = KemAlgorithm::from_tag(header.alg)
            .map_err(|_| KeyUpdateError::UnknownAlgorithm(header.alg))?;
        if kem_ct.len() != alg.ciphertext_len() {
            return Err(KeyUpdateError::KemCiphertextLength);
        }
        if ciphertext.len() < MIN_CIPHERTEXT {
            return Err(KeyUpdateError::CiphertextLength);
        }
        Ok(Self {
            header,
            alg,
            kem_ct,
            ciphertext,
        })
    }

    pub fn header(&self) -> &KeyUpdateHeader {
        &self.header
    }

    pub fn alg(&self) -> KemAlgorithm {
        self.alg
    }

    pub fn kem_ct(&self) -> &[u8] {
        &self.kem_ct
    }

    /// `nonce[24] || ciphertext || tag[16]`
    pub fn ciphertext(&self) -> &[u8] {
        &self.ciphertext
    }

    /// `"tracker/v1/key-update-sig" || header || kem_ct_len_be[2] || kem_ct
    /// || ciphertext`
    #[expect(
        clippy::expect_used,
        reason = "`new` admits only the kem_ct length of a supported algorithm"
    )]
    pub fn signature_frame(&self) -> Vec<u8> {
        let kem_ct_length =
            u16::try_from(self.kem_ct.len()).expect("a supported kem_ct fits in 2 bytes");
        [
            SIGNATURE,
            &self.header.to_bytes(),
            &kem_ct_length.to_be_bytes(),
            &self.kem_ct,
            &self.ciphertext,
        ]
        .concat()
    }

    /// Signs with the device named in the header.
    pub fn sign(&self, device: &DeviceSigningKey) -> [u8; 64] {
        device.sign(&self.signature_frame())
    }

    /// Checks `sig` under the sender's device key, which the caller has found
    /// certified by the project owner's key. Needs no secret, so it comes
    /// before [`open`](Self::open).
    pub fn verify_signature(
        &self,
        device_public: &[u8; 32],
        signature: &[u8; 64],
    ) -> Result<(), InvalidSignature> {
        verify_signature(device_public, &self.signature_frame(), signature)
    }

    /// Decapsulates with the account's seed for the header's `alg`, whose
    /// public key `kem_key` must name, opens, and parses the plaintext, whose
    /// epoch must be the header's and whose project must be `project_id`,
    /// that of the keyring's record for the stream.
    pub fn open(
        &self,
        seed: &KemSeed,
        project_id: &[u8; 16],
    ) -> Result<KeyUpdateContent, KeyUpdateError> {
        if seed.alg() != self.alg {
            return Err(KeyUpdateError::WrongAlgorithm);
        }
        if seed.public_key().hash() != self.header.kem_key {
            return Err(KeyUpdateError::WrongKemKey);
        }
        let shared = seed
            .decapsulate(&self.kem_ct)
            .map_err(|_| KeyUpdateError::KemCiphertextLength)?;
        let key = update_key(shared.expose(), &self.header);
        let plaintext = aead::open(&key, &self.header.aad(&self.kem_ct), &self.ciphertext)
            .map_err(|_| KeyUpdateError::Open)?;
        let content = KeyUpdateContent::decode(&plaintext)?;
        if content.epoch != self.header.epoch {
            return Err(KeyUpdateError::WrongEpoch);
        }
        if &content.project_id != project_id {
            return Err(KeyUpdateError::WrongProject);
        }
        Ok(content)
    }
}

/// `HKDF-Expand(HKDF-Extract("tracker/v1/key-update", ss),
/// "tracker/v1/key-update-aead" || header, 32)`
fn update_key(shared_secret: &[u8; 32], header: &KeyUpdateHeader) -> Zeroizing<[u8; 32]> {
    let (mut prk, hkdf) = Hkdf::<Sha256>::extract(Some(SALT), shared_secret);
    // `Hkdf` keeps its own copy of the PRK, which is not wiped.
    prk.zeroize();
    expand(&hkdf, &header.key_info())
}
