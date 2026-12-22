//! Sealing and opening invitations (docs/sync-encryption.md, "Invitation").
//!
//! `tracker-proto` encodes the same header frames for the relay. This crate
//! depends on no workspace crate, so it encodes them too; the tests check both
//! against the vectors of `tracker-proto`.
//!
//! The invitee's ordered checks are split so that a caller can keep the order:
//! [`SealedInvitation::new`] checks lengths and `alg` (step 1), the caller
//! compares the accounts (steps 1 and 2) and verifies the roster (step 3),
//! [`SealedInvitation::verify_signature`] needs no secret (step 4), and
//! [`SealedInvitation::open`] decapsulates, opens and checks the plaintext
//! against the roster epoch (step 5).

use std::fmt;

use hkdf::Hkdf;
use sha2::Sha256;
use thiserror::Error;
use zeroize::{Zeroize, Zeroizing};

use crate::{
    DeviceSigningKey, EntropyError, EpochKeys, InvalidSignature, KemAlgorithm, KemPublicKey,
    KemSeed, KeyEpoch, ProjectOpIdKey, SecureRandom, aead, keys::expand, sharing_records::Reader,
    verify_signature,
};

const SALT: &[u8] = b"tracker/v1/invite";
const KEY_INFO: &[u8] = b"tracker/v1/invite-aead";
const AAD: &[u8] = b"tracker/v1/invite-aad";
const SIGNATURE: &[u8] = b"tracker/v1/invite-sig";
const PLAINTEXT_VERSION: u8 = 0x01;
/// A nonce and a tag.
const MIN_CIPHERTEXT: usize = 24 + 16;
const PROJECT_NAME_MAX: usize = 200;
const OWNER_NAME_MAX: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum InvitationError {
    /// Refused before anything else; never fall back to another algorithm.
    #[error("key encapsulation algorithm {0:#04x} is not supported")]
    UnknownAlgorithm(u8),
    /// The header names another algorithm than the key or seed used.
    #[error("the invitation's algorithm does not match the encryption key")]
    WrongAlgorithm,
    #[error("the encapsulated key has the wrong length for its algorithm")]
    KemCiphertextLength,
    #[error("the invitation ciphertext is too short")]
    CiphertextLength,
    /// Not sealed to this seed with this header. No detail is given.
    #[error("the invitation cannot be opened with this account's encryption key")]
    Open,
    /// The plaintext breaks a rule of the specification.
    #[error("the invitation's content is malformed")]
    Malformed,
    /// The keys do not end at the roster epoch.
    #[error("the invitation's key epochs do not match the roster")]
    RosterEpoch,
    #[error(transparent)]
    Entropy(#[from] EntropyError),
}

/// The fields of an invitation that are sent in clear and bound to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InvitationHeader {
    pub sender_account: [u8; 32],
    pub recipient_account: [u8; 32],
    pub project_stream: [u8; 32],
    /// 32 random bytes.
    pub invite_id: [u8; 32],
    /// As received, so that a frame can be built for any value.
    pub alg: u8,
    /// The sender's signing device.
    pub device: [u8; 16],
}

impl InvitationHeader {
    pub const LEN: usize = 32 + 32 + 32 + 32 + 1 + 16;

    /// `sender_account[32] || recipient_account[32] || project_stream[32]
    /// || invite_id[32] || alg[1] || device[16]`
    pub fn to_bytes(&self) -> [u8; Self::LEN] {
        let mut bytes = [0; Self::LEN];
        let parts: [&[u8]; 6] = [
            &self.sender_account,
            &self.recipient_account,
            &self.project_stream,
            &self.invite_id,
            &[self.alg],
            &self.device,
        ];
        let mut at = 0;
        for part in parts {
            bytes[at..at + part.len()].copy_from_slice(part);
            at += part.len();
        }
        bytes
    }

    /// The HKDF-Expand info: `"tracker/v1/invite-aead" || header`.
    pub fn key_info(&self) -> Vec<u8> {
        [KEY_INFO, &self.to_bytes()].concat()
    }

    /// `"tracker/v1/invite-aad" || header || kem_ct`
    pub fn aad(&self, kem_ct: &[u8]) -> Vec<u8> {
        [AAD, &self.to_bytes(), kem_ct].concat()
    }
}

/// What an invitation gives the invitee. Names are those the owner chose;
/// a front end escapes them when it prints them.
pub struct InvitationContent {
    pub project_id: [u8; 16],
    pub op_id_key: ProjectOpIdKey,
    /// Every epoch from 1 to the roster epoch.
    pub keys: EpochKeys,
    /// At most 200 Unicode scalar values, no control characters.
    pub project_name: String,
    /// At most 50 Unicode scalar values, no control characters.
    pub owner_name: String,
}

impl InvitationContent {
    /// The plaintext: `01 || project_id[16] || project_op_id_key[32]
    /// || epoch_count_be[2] || epoch_count * (epoch_be[4] || content_key[32])
    /// || project_name_len_be[2] || project_name || owner_name_len_be[2]
    /// || owner_name`. A name that breaks its rule is `Malformed`.
    pub fn encode(&self) -> Result<Zeroizing<Vec<u8>>, InvitationError> {
        let mut bytes = Zeroizing::new(vec![PLAINTEXT_VERSION]);
        bytes.extend_from_slice(&self.project_id);
        bytes.extend_from_slice(self.op_id_key.expose());
        self.keys.encode_into(&mut bytes);
        for (name, max) in [
            (&self.project_name, PROJECT_NAME_MAX),
            (&self.owner_name, OWNER_NAME_MAX),
        ] {
            if !valid_name(name, max) {
                return Err(InvitationError::Malformed);
            }
            let length = u16::try_from(name.len()).map_err(|_| InvitationError::Malformed)?;
            bytes.extend_from_slice(&length.to_be_bytes());
            bytes.extend_from_slice(name.as_bytes());
        }
        Ok(bytes)
    }

    /// Parses a plaintext strictly: version `01`, epochs exactly 1 to
    /// `epoch_count` with at least one, valid names, no trailing bytes.
    pub fn decode(plaintext: &[u8]) -> Result<Self, InvitationError> {
        let malformed = |_| InvitationError::Malformed;
        let mut reader = Reader(plaintext);
        if reader.array::<1>().map_err(malformed)? != &[PLAINTEXT_VERSION] {
            return Err(InvitationError::Malformed);
        }
        let project_id = *reader.array().map_err(malformed)?;
        let op_id_key = ProjectOpIdKey::from_bytes(*reader.array().map_err(malformed)?);
        let keys = EpochKeys::decode(&mut reader).map_err(malformed)?;
        let project_name = read_name(&mut reader, PROJECT_NAME_MAX)?;
        let owner_name = read_name(&mut reader, OWNER_NAME_MAX)?;
        reader.finish().map_err(malformed)?;
        Ok(Self {
            project_id,
            op_id_key,
            keys,
            project_name,
            owner_name,
        })
    }

    /// Seals the content to `recipient`. The header's `alg` must be the key's.
    /// Draws the encapsulation randomness, then the nonce, from `random`.
    pub fn seal(
        &self,
        header: &InvitationHeader,
        recipient: &KemPublicKey,
        random: &mut impl SecureRandom,
    ) -> Result<SealedInvitation, InvitationError> {
        if header.alg != recipient.alg().tag() {
            return Err(InvitationError::WrongAlgorithm);
        }
        let plaintext = self.encode()?;
        let encapsulated = recipient.encapsulate(random)?;
        let key = invite_key(encapsulated.shared_secret.expose(), header);
        let ciphertext = aead::seal(
            &key,
            &header.aad(&encapsulated.ciphertext),
            &plaintext,
            random,
        )?;
        Ok(SealedInvitation {
            header: *header,
            alg: recipient.alg(),
            kem_ct: encapsulated.ciphertext,
            ciphertext,
        })
    }
}

impl fmt::Debug for InvitationContent {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("InvitationContent")
            .field("keys", &self.keys)
            .finish_non_exhaustive()
    }
}

/// An invitation whose lengths and algorithm have been checked. It holds no
/// secret: the signature is over these bytes, and anyone may check it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedInvitation {
    header: InvitationHeader,
    alg: KemAlgorithm,
    kem_ct: Vec<u8>,
    ciphertext: Vec<u8>,
}

impl SealedInvitation {
    /// For a received invitation: `alg` is supported, `kem_ct` has its length
    /// and the ciphertext holds at least a nonce and a tag.
    pub fn new(
        header: InvitationHeader,
        kem_ct: Vec<u8>,
        ciphertext: Vec<u8>,
    ) -> Result<Self, InvitationError> {
        let alg = KemAlgorithm::from_tag(header.alg)
            .map_err(|_| InvitationError::UnknownAlgorithm(header.alg))?;
        if kem_ct.len() != alg.ciphertext_len() {
            return Err(InvitationError::KemCiphertextLength);
        }
        if ciphertext.len() < MIN_CIPHERTEXT {
            return Err(InvitationError::CiphertextLength);
        }
        Ok(Self {
            header,
            alg,
            kem_ct,
            ciphertext,
        })
    }

    pub fn header(&self) -> &InvitationHeader {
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

    /// `"tracker/v1/invite-sig" || header || kem_ct_len_be[2] || kem_ct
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
    /// certified by the roster's owner key. Needs no secret, so it comes
    /// before [`open`](Self::open).
    pub fn verify_signature(
        &self,
        device_public: &[u8; 32],
        signature: &[u8; 64],
    ) -> Result<(), InvalidSignature> {
        verify_signature(device_public, &self.signature_frame(), signature)
    }

    /// Decapsulates with the account's seed for the header's `alg`, opens, and
    /// parses the plaintext, whose epochs must end at `roster_epoch`.
    pub fn open(
        &self,
        seed: &KemSeed,
        roster_epoch: KeyEpoch,
    ) -> Result<InvitationContent, InvitationError> {
        let content = self.open_unchecked_epochs(seed)?;
        if content.keys.latest() != roster_epoch {
            return Err(InvitationError::RosterEpoch);
        }
        Ok(content)
    }

    /// Opens as [`open`](Self::open) does, without checking the epochs
    /// against a roster, so that a front end can show what an invitation
    /// says before its roster is read. Accepting uses `open`, after the
    /// signature.
    pub fn open_unchecked_epochs(
        &self,
        seed: &KemSeed,
    ) -> Result<InvitationContent, InvitationError> {
        if seed.alg() != self.alg {
            return Err(InvitationError::WrongAlgorithm);
        }
        let shared = seed
            .decapsulate(&self.kem_ct)
            .map_err(|_| InvitationError::KemCiphertextLength)?;
        let key = invite_key(shared.expose(), &self.header);
        let plaintext = aead::open(&key, &self.header.aad(&self.kem_ct), &self.ciphertext)
            .map_err(|_| InvitationError::Open)?;
        InvitationContent::decode(&plaintext)
    }
}

/// `HKDF-Expand(HKDF-Extract("tracker/v1/invite", ss), "tracker/v1/invite-aead"
/// || header, 32)`
fn invite_key(shared_secret: &[u8; 32], header: &InvitationHeader) -> Zeroizing<[u8; 32]> {
    let (mut prk, hkdf) = Hkdf::<Sha256>::extract(Some(SALT), shared_secret);
    // `Hkdf` keeps its own copy of the PRK, which is not wiped.
    prk.zeroize();
    expand(&hkdf, &header.key_info())
}

/// Valid UTF-8 is given by `String`. Control characters are those of Unicode
/// category Cc: C0, DEL and C1.
fn valid_name(name: &str, max: usize) -> bool {
    name.chars().count() <= max && !name.chars().any(char::is_control)
}

fn read_name(reader: &mut Reader<'_>, max: usize) -> Result<String, InvitationError> {
    let malformed = |_| InvitationError::Malformed;
    let length = u16::from_be_bytes(*reader.array().map_err(malformed)?);
    let bytes = reader.slice(usize::from(length)).map_err(malformed)?;
    let name = std::str::from_utf8(bytes).map_err(|_| InvitationError::Malformed)?;
    if !valid_name(name, max) {
        return Err(InvitationError::Malformed);
    }
    Ok(name.to_owned())
}
