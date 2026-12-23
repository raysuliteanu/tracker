//! Key encapsulation for sharing (docs/sync-encryption.md, "Key
//! encapsulation"). Every operation names its algorithm, so a second one can
//! be added beside `01`; no type of the underlying crates is public.

use std::{convert::Infallible, fmt};

use sha2::{Digest, Sha256};
use thiserror::Error;
use x_wing::{
    Decapsulate, Decapsulator, Encapsulate, KeyExport, TryKeyInit,
    kem::common::rand_core::{TryCryptoRng, TryRng, utils},
};
use zeroize::{Zeroize, Zeroizing};

use crate::{EntropyError, SecureRandom, random_bytes};

const X_WING_SEED: usize = x_wing::DECAPSULATION_KEY_SIZE;
const X_WING_PUBLIC_KEY: usize = x_wing::ENCAPSULATION_KEY_SIZE;
const X_WING_CIPHERTEXT: usize = x_wing::CIPHERTEXT_SIZE;
const X_WING_RANDOMNESS: usize = x_wing::ENCAPSULATION_RANDOMNESS_SIZE;
/// The ML-KEM-768 part of an X-Wing public key starts with `t_hat`, 384 bytes
/// for each of its 3 polynomials (FIPS 203 §7.2).
const ML_KEM_768_T_HAT: usize = 384 * 3;
const ML_KEM_Q: u16 = 3329;

/// A key encapsulation algorithm, by its one-byte `alg` tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum KemAlgorithm {
    /// `01`: X-Wing exactly as revision 06 of draft-connolly-cfrg-xwing-kem
    /// specifies, whatever a later revision says.
    XWing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum KemError {
    /// Never fall back to another algorithm.
    #[error("key encapsulation algorithm {0:#04x} is not supported")]
    UnknownAlgorithm(u8),
    #[error("the encryption public key has the wrong length for its algorithm")]
    PublicKeyLength,
    /// The key fails the encapsulation-key check of FIPS 203 §7.2.
    #[error("the encryption public key is not valid")]
    InvalidPublicKey,
    #[error("the encryption key seed has the wrong length for its algorithm")]
    SeedLength,
    #[error("the encapsulated key has the wrong length for its algorithm")]
    CiphertextLength,
}

impl KemAlgorithm {
    pub fn from_tag(tag: u8) -> Result<Self, KemError> {
        match tag {
            0x01 => Ok(Self::XWing),
            _ => Err(KemError::UnknownAlgorithm(tag)),
        }
    }

    pub fn tag(self) -> u8 {
        match self {
            Self::XWing => 0x01,
        }
    }

    pub fn seed_len(self) -> usize {
        match self {
            Self::XWing => X_WING_SEED,
        }
    }

    pub fn public_key_len(self) -> usize {
        match self {
            Self::XWing => X_WING_PUBLIC_KEY,
        }
    }

    pub fn ciphertext_len(self) -> usize {
        match self {
            Self::XWing => X_WING_CIPHERTEXT,
        }
    }
}

impl TryFrom<u8> for KemAlgorithm {
    type Error = KemError;

    fn try_from(tag: u8) -> Result<Self, KemError> {
        Self::from_tag(tag)
    }
}

/// The seed of an account's encryption key, held in its keyring. It is wiped
/// when dropped and not printed by `Debug`.
pub struct KemSeed {
    alg: KemAlgorithm,
    seed: Zeroizing<[u8; X_WING_SEED]>,
}

impl KemSeed {
    pub fn generate(
        alg: KemAlgorithm,
        random: &mut impl SecureRandom,
    ) -> Result<Self, EntropyError> {
        match alg {
            KemAlgorithm::XWing => Ok(Self {
                alg,
                seed: Zeroizing::new(random_bytes(random)?),
            }),
        }
    }

    /// For a seed read back from the keyring.
    pub fn from_bytes(alg: KemAlgorithm, bytes: &[u8]) -> Result<Self, KemError> {
        match alg {
            KemAlgorithm::XWing => Ok(Self {
                alg,
                seed: Zeroizing::new(bytes.try_into().map_err(|_| KemError::SeedLength)?),
            }),
        }
    }

    pub fn alg(&self) -> KemAlgorithm {
        self.alg
    }

    /// The raw seed, only for the keyring.
    pub fn expose(&self) -> &[u8] {
        self.seed.as_slice()
    }

    pub fn public_key(&self) -> KemPublicKey {
        match self.alg {
            KemAlgorithm::XWing => {
                let key = self.x_wing_key();
                let public = key.encapsulation_key().clone();
                KemPublicKey {
                    alg: self.alg,
                    bytes: public.to_bytes().to_vec(),
                    key: Box::new(public),
                }
            }
        }
    }

    /// A tampered ciphertext of the right length gives a different secret, not
    /// an error (implicit rejection). A low-order X25519 share is accepted, as
    /// the draft permits; the ML-KEM part still protects the secret.
    pub fn decapsulate(&self, ciphertext: &[u8]) -> Result<KemSharedSecret, KemError> {
        match self.alg {
            KemAlgorithm::XWing => {
                let ciphertext = x_wing::Ciphertext::try_from(ciphertext)
                    .map_err(|_| KemError::CiphertextLength)?;
                Ok(KemSharedSecret::wiping(
                    self.x_wing_key().decapsulate(&ciphertext),
                ))
            }
        }
    }

    /// The library wipes this key when it is dropped.
    fn x_wing_key(&self) -> x_wing::DecapsulationKey {
        x_wing::DecapsulationKey::from(*self.seed)
    }
}

impl fmt::Debug for KemSeed {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("KemSeed(redacted)")
    }
}

/// An encryption public key that has passed the checks for its algorithm, so
/// it may be encapsulated to.
#[derive(Clone)]
pub struct KemPublicKey {
    alg: KemAlgorithm,
    bytes: Vec<u8>,
    key: Box<x_wing::EncapsulationKey>,
}

impl KemPublicKey {
    /// Requires the length of `alg`. For X-Wing, the ML-KEM part must also
    /// pass the modulus check of FIPS 203 §7.2, which this crate does itself
    /// rather than rely on the library.
    pub fn new(alg: KemAlgorithm, bytes: &[u8]) -> Result<Self, KemError> {
        match alg {
            KemAlgorithm::XWing => {
                if bytes.len() != X_WING_PUBLIC_KEY {
                    return Err(KemError::PublicKeyLength);
                }
                if !passes_modulus_check(&bytes[..ML_KEM_768_T_HAT]) {
                    return Err(KemError::InvalidPublicKey);
                }
                let key = x_wing::EncapsulationKey::new_from_slice(bytes)
                    .map_err(|_| KemError::InvalidPublicKey)?;
                Ok(Self {
                    alg,
                    bytes: bytes.to_vec(),
                    key: Box::new(key),
                })
            }
        }
    }

    pub fn alg(&self) -> KemAlgorithm {
        self.alg
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// `SHA256(kem_public)`, the `kem_key` of a key update sealed to this key.
    pub fn hash(&self) -> [u8; 32] {
        Sha256::digest(&self.bytes).into()
    }

    /// Draws the encapsulation randomness, 64 bytes for X-Wing, from `random`
    /// before encapsulating.
    pub fn encapsulate(
        &self,
        random: &mut impl SecureRandom,
    ) -> Result<Encapsulated, EntropyError> {
        match self.alg {
            KemAlgorithm::XWing => {
                let mut drawn = Drawn {
                    bytes: Zeroizing::new(random_bytes(random)?),
                    served: 0,
                };
                let (ciphertext, shared) = self.key.encapsulate_with_rng(&mut drawn);
                Ok(Encapsulated {
                    ciphertext: ciphertext.to_vec(),
                    shared_secret: KemSharedSecret::wiping(shared),
                })
            }
        }
    }
}

impl fmt::Debug for KemPublicKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("KemPublicKey")
            .field("alg", &self.alg)
            .finish_non_exhaustive()
    }
}

impl PartialEq for KemPublicKey {
    fn eq(&self, other: &Self) -> bool {
        self.alg == other.alg && self.bytes == other.bytes
    }
}

impl Eq for KemPublicKey {}

/// The result of encapsulating: send `ciphertext`, keep `shared_secret`.
#[derive(Debug)]
pub struct Encapsulated {
    pub ciphertext: Vec<u8>,
    pub shared_secret: KemSharedSecret,
}

/// The 32-byte secret both sides of an encapsulation share. It is wiped when
/// dropped and not printed by `Debug`.
pub struct KemSharedSecret(Zeroizing<[u8; 32]>);

impl KemSharedSecret {
    fn wiping(mut shared: x_wing::SharedKey) -> Self {
        let secret = Self(Zeroizing::new(shared.0));
        shared.as_mut_slice().zeroize();
        secret
    }

    pub fn expose(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for KemSharedSecret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("KemSharedSecret(redacted)")
    }
}

/// FIPS 203 §7.2: every 12-bit coefficient that ByteEncode₁₂ packed into
/// `t_hat`, two in each three bytes, is below q.
fn passes_modulus_check(t_hat: &[u8]) -> bool {
    let (pairs, rest) = t_hat.as_chunks::<3>();
    rest.is_empty()
        && pairs.iter().all(|&[first, middle, last]| {
            let low = u16::from(first) | (u16::from(middle & 0x0f) << 8);
            let high = u16::from(middle >> 4) | (u16::from(last) << 4);
            low < ML_KEM_Q && high < ML_KEM_Q
        })
}

/// Serves the encapsulation randomness drawn beforehand from the caller's
/// fallible source, so that only public API of `x-wing` is used.
struct Drawn {
    bytes: Zeroizing<[u8; X_WING_RANDOMNESS]>,
    served: usize,
}

impl TryRng for Drawn {
    type Error = Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Infallible> {
        utils::next_word_via_fill(self)
    }

    fn try_next_u64(&mut self) -> Result<u64, Infallible> {
        utils::next_word_via_fill(self)
    }

    #[expect(
        clippy::expect_used,
        reason = "x-wing 0.1.1, pinned, draws exactly 64 bytes; the vectors check it"
    )]
    fn try_fill_bytes(&mut self, destination: &mut [u8]) -> Result<(), Infallible> {
        let end = self.served + destination.len();
        destination.copy_from_slice(
            self.bytes
                .get(self.served..end)
                .expect("x-wing draws no more than its 64 bytes of randomness"),
        );
        self.served = end;
        Ok(())
    }
}

impl TryCryptoRng for Drawn {}

#[cfg(test)]
mod tests {
    use x_wing::TryKeyInit;

    use super::{KemAlgorithm, KemSeed, ML_KEM_768_T_HAT, passes_modulus_check};

    #[test]
    fn a_generated_key_passes_the_modulus_check() {
        let seed = KemSeed::from_bytes(KemAlgorithm::XWing, &[9; 32]).expect("32 bytes");
        let public = seed.public_key();

        assert!(passes_modulus_check(&public.as_bytes()[..ML_KEM_768_T_HAT]));
    }

    /// The library rejects such a key too; this crate does not rely on it.
    #[test]
    fn the_library_also_refuses_a_key_that_fails_the_modulus_check() {
        let seed = KemSeed::from_bytes(KemAlgorithm::XWing, &[9; 32]).expect("32 bytes");
        let mut bytes = seed.public_key().as_bytes().to_vec();
        bytes[0] = 0xff;
        bytes[1] |= 0x0f;

        assert!(!passes_modulus_check(&bytes[..ML_KEM_768_T_HAT]));
        assert!(x_wing::EncapsulationKey::new_from_slice(&bytes).is_err());
    }
}
