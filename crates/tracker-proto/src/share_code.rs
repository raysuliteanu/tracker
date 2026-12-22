//! Share codes: a sync account ID written for people to copy, in lowercase
//! RFC 4648 base32 with a short check. See "Account encryption key and key
//! bundle" in `docs/sync-encryption.md`.

use std::{fmt, str::FromStr};

use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::SyncAccountId;

/// A sync account ID as a share code. The code is public; its check catches
/// typing errors only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ShareCode(SyncAccountId);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum InvalidShareCode {
    #[error("a share code starts with tracker-share-1-")]
    Prefix,
    #[error("a share code has only the letters a to z, the digits 2 to 7, dashes and spaces")]
    Character,
    #[error("a share code has 55 letters and digits after its prefix")]
    Length,
    #[error("a share code's last character is not one that a share code can end with")]
    PadBits,
    #[error("the share code has a typing error")]
    Check,
}

const PREFIX: &str = "tracker-share-1-";
const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
/// `sync_account_id[32] || check[2]`.
const DATA_LENGTH: usize = 34;
/// 272 bits in 5-bit characters, the last with 3 pad bits.
const TEXT_LENGTH: usize = (DATA_LENGTH * 8).div_ceil(5);
const GROUP: usize = 5;

impl ShareCode {
    pub const fn account(&self) -> SyncAccountId {
        self.0
    }
}

impl From<SyncAccountId> for ShareCode {
    fn from(account: SyncAccountId) -> Self {
        Self(account)
    }
}

fn check(account: &SyncAccountId) -> [u8; 2] {
    let digest = Sha256::new()
        .chain_update(b"tracker/v1/share-code")
        .chain_update(account.as_bytes())
        .finalize();
    [digest[0], digest[1]]
}

impl fmt::Display for ShareCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let data = [self.0.as_bytes().as_slice(), &check(&self.0)].concat();
        let mut bits = 0u32;
        let mut held = 0;
        let mut written = 0;
        formatter.write_str(PREFIX)?;
        let mut symbols = Vec::with_capacity(TEXT_LENGTH);
        for byte in data {
            bits = (bits << 8) | u32::from(byte);
            held += 8;
            while held >= 5 {
                held -= 5;
                symbols.push((bits >> held) & 31);
            }
        }
        if held > 0 {
            symbols.push((bits << (5 - held)) & 31);
        }
        for symbol in symbols {
            if written > 0 && written % GROUP == 0 {
                formatter.write_str("-")?;
            }
            write!(formatter, "{}", char::from(ALPHABET[symbol as usize]))?;
            written += 1;
        }
        Ok(())
    }
}

impl FromStr for ShareCode {
    type Err = InvalidShareCode;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let body = text.strip_prefix(PREFIX).ok_or(InvalidShareCode::Prefix)?;
        let mut symbols = Vec::with_capacity(TEXT_LENGTH);
        for character in body.chars() {
            if character == '-' || character.is_ascii_whitespace() {
                continue;
            }
            let lower = character.to_ascii_lowercase();
            let symbol = ALPHABET
                .iter()
                .position(|&letter| char::from(letter) == lower)
                .ok_or(InvalidShareCode::Character)?;
            symbols.push(symbol as u32);
        }
        if symbols.len() != TEXT_LENGTH {
            return Err(InvalidShareCode::Length);
        }

        let mut data = Vec::with_capacity(DATA_LENGTH);
        let mut bits = 0u32;
        let mut held = 0;
        for symbol in symbols {
            bits = (bits << 5) | symbol;
            held += 5;
            if held >= 8 {
                held -= 8;
                data.push((bits >> held) as u8);
            }
        }
        if bits & ((1 << held) - 1) != 0 {
            return Err(InvalidShareCode::PadBits);
        }

        let (account, code_check) = data.split_at(32);
        let account =
            SyncAccountId::from_bytes(account.try_into().map_err(|_| InvalidShareCode::Length)?);
        if code_check != check(&account) {
            return Err(InvalidShareCode::Check);
        }
        Ok(Self(account))
    }
}
