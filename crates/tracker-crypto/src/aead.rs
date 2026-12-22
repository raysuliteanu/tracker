//! XChaCha20-Poly1305 with a fresh random nonce for every seal. Sealed bytes are
//! `nonce[24] || ciphertext || tag[16]`, as in docs/sync-encryption.md.

use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use thiserror::Error;
use zeroize::Zeroizing;

use crate::{EntropyError, KeyringKey, ProjectKey, SecureRandom, random_bytes};

const NONCE_LENGTH: usize = 24;

/// The bytes are not authentic for this key and associated data. No detail is
/// given, so a failure reveals nothing about why.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("the encrypted record cannot be opened with this key")]
pub struct OpenError;

macro_rules! aead_key {
    ($($name:ident),*) => {$(
        impl $name {
            /// Encrypts `plaintext`, bound to `aad`. Never reuse sealed bytes
            /// for different data; seal again instead.
            pub fn seal(
                &self,
                aad: &[u8],
                plaintext: &[u8],
                random: &mut impl SecureRandom,
            ) -> Result<Vec<u8>, EntropyError> {
                seal(self.expose(), aad, plaintext, random)
            }

            pub fn open(&self, aad: &[u8], sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>, OpenError> {
                open(self.expose(), aad, sealed)
            }
        }
    )*};
}

aead_key!(ProjectKey, KeyringKey);

#[expect(
    clippy::expect_used,
    reason = "XChaCha20-Poly1305 only fails for plaintexts of about 256 GiB"
)]
pub(crate) fn seal(
    key: &[u8; 32],
    aad: &[u8],
    plaintext: &[u8],
    random: &mut impl SecureRandom,
) -> Result<Vec<u8>, EntropyError> {
    let nonce: [u8; NONCE_LENGTH] = random_bytes(random)?;
    let sealed = XChaCha20Poly1305::new(&(*key).into())
        .encrypt(
            &XNonce::from(nonce),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .expect("plaintext is within the AEAD limit");
    Ok([nonce.as_slice(), &sealed].concat())
}

pub(crate) fn open(
    key: &[u8; 32],
    aad: &[u8],
    sealed: &[u8],
) -> Result<Zeroizing<Vec<u8>>, OpenError> {
    let (nonce, ciphertext) = sealed.split_at_checked(NONCE_LENGTH).ok_or(OpenError)?;
    let nonce: [u8; NONCE_LENGTH] = nonce.try_into().map_err(|_| OpenError)?;
    XChaCha20Poly1305::new(&(*key).into())
        .decrypt(
            &XNonce::from(nonce),
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .map(Zeroizing::new)
        .map_err(|_| OpenError)
}
