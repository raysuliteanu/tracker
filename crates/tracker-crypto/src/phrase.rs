//! The recovery phrase: `tracker-v1` and 24 words encoding the 256-bit
//! account secret every key derives from.

use std::fmt;

use bip39::{Language, Mnemonic};
use thiserror::Error;
use zeroize::Zeroizing;

use crate::{EntropyError, SecureRandom, random_bytes};

const PREFIX: &str = "tracker-v1";
const WORDS: usize = 24;

/// The account's 256-bit recovery entropy, shown to the user as `tracker-v1`
/// and 24 English BIP-39 words. Keys come from the entropy itself, never from
/// a BIP-39 wallet seed.
///
/// It is wiped when dropped, cannot be serialized, and is not printed by
/// `Debug`. Never store it.
pub struct RecoveryPhrase {
    entropy: Zeroizing<[u8; 32]>,
}

/// Why a phrase was rejected. Errors never contain the phrase's words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum PhraseError {
    #[error("a recovery phrase starts with tracker-v1")]
    UnsupportedPrefix,
    #[error("a recovery phrase has 24 words after tracker-v1, not {0}")]
    WordCount(usize),
    /// The position counts from 1, after the prefix.
    #[error("word {0} of the recovery phrase is not in the word list")]
    UnknownWord(usize),
    #[error("the recovery phrase is mistyped: its checksum does not match")]
    Checksum,
}

impl RecoveryPhrase {
    pub fn generate(random: &mut impl SecureRandom) -> Result<Self, EntropyError> {
        Ok(Self {
            entropy: Zeroizing::new(random_bytes(random)?),
        })
    }

    /// Accepts extra ASCII whitespace anywhere, but the prefix and words must be
    /// exact and lowercase.
    pub fn parse(text: &str) -> Result<Self, PhraseError> {
        let mut parts = text.split_ascii_whitespace();
        if parts.next() != Some(PREFIX) {
            return Err(PhraseError::UnsupportedPrefix);
        }
        let words: Vec<&str> = parts.collect();
        if words.len() != WORDS {
            return Err(PhraseError::WordCount(words.len()));
        }
        // `bip39` would also split on Unicode whitespace, such as a no-break
        // space inside a word, so look every word up here first.
        if let Some(position) = words
            .iter()
            .position(|word| Language::English.find_word(word).is_none())
        {
            return Err(PhraseError::UnknownWord(position + 1));
        }
        let normalized = Zeroizing::new(words.join(" "));
        // The words and their count are checked above, so only the checksum is left.
        let mnemonic = Mnemonic::parse_in_normalized(Language::English, &normalized)
            .map_err(|_| PhraseError::Checksum)?;
        let (bytes, length) = mnemonic.to_entropy_array();
        let bytes = Zeroizing::new(bytes);
        let mut entropy = Zeroizing::new([0; 32]);
        if length != entropy.len() {
            return Err(PhraseError::WordCount(words.len()));
        }
        entropy.copy_from_slice(&bytes[..length]);
        Ok(Self { entropy })
    }

    /// The text to show the user once, at account creation.
    #[expect(
        clippy::expect_used,
        reason = "BIP-39 accepts 32 bytes, the only length this type holds"
    )]
    pub fn reveal(&self) -> Zeroizing<String> {
        let mnemonic = Mnemonic::from_entropy_in(Language::English, self.entropy.as_slice())
            .expect("32 bytes is a valid BIP-39 entropy length");
        let mut text = Zeroizing::new(String::from(PREFIX));
        for word in mnemonic.words() {
            text.push(' ');
            text.push_str(word);
        }
        text
    }

    pub(crate) fn entropy(&self) -> &[u8; 32] {
        &self.entropy
    }
}

impl fmt::Debug for RecoveryPhrase {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("RecoveryPhrase(redacted)")
    }
}
