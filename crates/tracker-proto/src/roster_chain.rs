//! A roster verified as a chain: the rules that need the earlier entries, so
//! that the relay and every client accept exactly the same rosters. See
//! "Roster" in `docs/sync-encryption.md` and `docs/sync-wire-protocol.md`.
//!
//! Signatures are checked through the caller's [`RosterSigners`], so this crate
//! needs no signature library.

use thiserror::Error;

use crate::{
    AccountKey, DeviceId, DeviceKey, InvalidRosterRecord, PersonId, RosterEntry, RosterHash,
    RosterRecord, RosterSignature, Sequence, StreamId, SyncAccountId, VERSION,
};

/// Why an entry cannot follow a roster. Each rule has its own error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum InvalidRosterEntry {
    #[error("roster entry version {0} is not supported")]
    Version(u32),
    #[error("the entry names another owner or stream than the roster's")]
    OtherRoster,
    #[error("the entry's index is not the one after the head")]
    Index,
    #[error("the entry's prev is not the hash of the head entry")]
    Prev,
    /// What the entry's record alone decides, including an unknown type and an
    /// owner record anywhere but index 1.
    #[error(transparent)]
    Record(#[from] InvalidRosterRecord),
    #[error("the signing device is not certified by the owner's account key")]
    Signer,
    #[error("the entry's signature does not verify")]
    Signature,
    #[error("the entry adds an account that is already on the roster")]
    DuplicateAccount,
    #[error("the entry adds a person ID that is already on the roster")]
    DuplicatePerson,
    #[error("the entry's epoch is below the roster epoch")]
    EpochDecreased,
}

impl InvalidRosterEntry {
    /// Whether the entry is of a record type that this version does not know:
    /// a client reports that an upgrade is needed, and the relay answers
    /// `unsupported_version`. It is never skipped.
    pub fn is_unknown_type(&self) -> bool {
        matches!(self, Self::Record(InvalidRosterRecord::UnknownType(_)))
    }
}

/// How the caller checks signers and signatures.
pub trait RosterSigners {
    /// The key of `device` if the account key `owner_key` certifies it for
    /// `owner`: a client verifies the device's certificate, the relay looks up
    /// the device enrolled under `owner`.
    fn certified_key(
        &self,
        owner: SyncAccountId,
        owner_key: &AccountKey,
        device: DeviceId,
    ) -> Option<DeviceKey>;

    /// Whether `sig` is a valid strict Ed25519 signature of `message` by `key`.
    fn verifies(&self, key: &DeviceKey, message: &[u8], sig: &RosterSignature) -> bool;
}

/// An account on a roster, the owner included, as its entry added it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RosterAccount {
    pub account_id: SyncAccountId,
    pub account_key: AccountKey,
    pub person_id: PersonId,
    /// The first key epoch of its membership; for the owner, the epoch that
    /// entry 1 names, although the owner's membership starts at epoch 1.
    pub epoch: u32,
    /// The entry that added it.
    pub index: Sequence,
}

/// A roster's verified entries, summarized: everything the next entry is
/// checked against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RosterChain {
    owner: SyncAccountId,
    stream: StreamId,
    head: Sequence,
    head_hash: RosterHash,
    /// In index order, the owner first.
    accounts: Vec<RosterAccount>,
}

impl RosterChain {
    /// The roster of `owner`'s project `stream` before its first entry.
    pub fn new(owner: SyncAccountId, stream: StreamId) -> Self {
        Self {
            owner,
            stream,
            head: Sequence::ZERO,
            head_hash: RosterHash::ZERO,
            accounts: Vec::new(),
        }
    }

    /// A roster from the state that an earlier verification stored: its head,
    /// the head entry's chain hash, and its accounts in index order. `None` if
    /// they cannot describe a verified roster: in this version each entry adds
    /// one account, and the first is the owner.
    pub fn resume(
        owner: SyncAccountId,
        stream: StreamId,
        head: Sequence,
        head_hash: RosterHash,
        accounts: Vec<RosterAccount>,
    ) -> Option<Self> {
        let in_order = accounts
            .iter()
            .enumerate()
            .all(|(at, account)| account.index.get() == at as u64 + 1);
        let owner_first = accounts.first().is_none_or(|first| {
            first.account_id == owner && first.account_key.sync_account_id() == owner
        });
        let empty_at_zero = (head == Sequence::ZERO) == (head_hash == RosterHash::ZERO);
        if accounts.len() as u64 != head.get() || !in_order || !owner_first || !empty_at_zero {
            return None;
        }
        Some(Self {
            owner,
            stream,
            head,
            head_hash,
            accounts,
        })
    }

    /// Verifies `entries` from index 1, in order. On failure, returns the
    /// position in `entries` of the first entry that does not follow.
    pub fn verify(
        owner: SyncAccountId,
        stream: StreamId,
        entries: &[RosterEntry],
        signers: &impl RosterSigners,
    ) -> Result<Self, (usize, InvalidRosterEntry)> {
        let mut chain = Self::new(owner, stream);
        for (at, entry) in entries.iter().enumerate() {
            chain.append(entry, signers).map_err(|error| (at, error))?;
        }
        Ok(chain)
    }

    pub fn owner(&self) -> SyncAccountId {
        self.owner
    }

    pub fn stream(&self) -> StreamId {
        self.stream
    }

    /// The index of the last verified entry, or 0 before the first.
    pub fn head(&self) -> Sequence {
        self.head
    }

    /// The `prev` that the next entry must carry.
    pub fn head_hash(&self) -> RosterHash {
        self.head_hash
    }

    /// The owner's account key, from entry 1.
    pub fn owner_key(&self) -> Option<AccountKey> {
        self.accounts.first().map(|owner| owner.account_key)
    }

    /// The roster epoch: the highest epoch of any entry, or 0 before the first.
    pub fn epoch(&self) -> u32 {
        self.accounts
            .iter()
            .map(|account| account.epoch)
            .max()
            .unwrap_or(0)
    }

    /// The accounts on the roster, in index order, the owner first.
    pub fn accounts(&self) -> &[RosterAccount] {
        &self.accounts
    }

    /// The account, if the roster lists it.
    pub fn account(&self, account: &SyncAccountId) -> Option<&RosterAccount> {
        self.accounts
            .iter()
            .find(|listed| listed.account_id == *account)
    }

    /// Checks that `entry` can follow the head, and returns the account it
    /// adds. Nothing changes; [`RosterChain::append`] also records it.
    pub fn verify_next(
        &self,
        entry: &RosterEntry,
        signers: &impl RosterSigners,
    ) -> Result<RosterAccount, InvalidRosterEntry> {
        if entry.v != VERSION {
            return Err(InvalidRosterEntry::Version(entry.v));
        }
        if entry.owner != self.owner || entry.stream != self.stream {
            return Err(InvalidRosterEntry::OtherRoster);
        }
        if self.head.next() != Some(entry.index) {
            return Err(InvalidRosterEntry::Index);
        }
        if entry.prev != self.head_hash {
            return Err(InvalidRosterEntry::Prev);
        }
        // Entry 1 brings the owner's key; later entries are checked against
        // it. A later entry's signature is checked before its record, so an
        // unknown type is reported only for an entry that the owner signed.
        let (owner_key, decoded) = match self.owner_key() {
            Some(key) => (key, None),
            None => {
                let record = entry.record()?;
                match record {
                    RosterRecord::Owner { account_key, .. } => (account_key, Some(record)),
                    // `record` places the owner record exactly at index 1.
                    RosterRecord::Member { .. } => {
                        return Err(InvalidRosterRecord::Position.into());
                    }
                }
            }
        };
        let device_key = signers
            .certified_key(self.owner, &owner_key, entry.device)
            .ok_or(InvalidRosterEntry::Signer)?;
        let frame = entry
            .signature_frame()
            .map_err(|_| InvalidRosterEntry::Version(entry.v))?;
        if !signers.verifies(&device_key, &frame, &entry.sig) {
            return Err(InvalidRosterEntry::Signature);
        }
        let record = match decoded {
            Some(record) => record,
            None => entry.record()?,
        };
        match record {
            RosterRecord::Owner {
                account_key,
                person_id,
                epoch,
            } => Ok(RosterAccount {
                account_id: self.owner,
                account_key,
                person_id,
                epoch,
                index: entry.index,
            }),
            RosterRecord::Member {
                account_id,
                account_key,
                person_id,
                epoch,
            } => {
                if self.account(&account_id).is_some() {
                    return Err(InvalidRosterEntry::DuplicateAccount);
                }
                if self
                    .accounts
                    .iter()
                    .any(|listed| listed.person_id == person_id)
                {
                    return Err(InvalidRosterEntry::DuplicatePerson);
                }
                if epoch < self.epoch() {
                    return Err(InvalidRosterEntry::EpochDecreased);
                }
                Ok(RosterAccount {
                    account_id,
                    account_key,
                    person_id,
                    epoch,
                    index: entry.index,
                })
            }
        }
    }

    /// Verifies `entry` as [`RosterChain::verify_next`] does and makes it the
    /// head.
    pub fn append(
        &mut self,
        entry: &RosterEntry,
        signers: &impl RosterSigners,
    ) -> Result<RosterAccount, InvalidRosterEntry> {
        let account = self.verify_next(entry, signers)?;
        self.head_hash = entry
            .chain_hash()
            .map_err(|_| InvalidRosterEntry::Version(entry.v))?;
        self.head = entry.index;
        self.accounts.push(account);
        Ok(account)
    }
}
