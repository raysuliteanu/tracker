//! A roster verified as a chain: the rules that need the earlier entries, so
//! that the relay and every client accept exactly the same rosters, and the
//! memberships it derives. See "Roster" and "Removing a member" in
//! `docs/sync-encryption.md` and `docs/sync-wire-protocol.md`.
//!
//! Signatures are checked through the caller's [`RosterSigners`], so this crate
//! needs no signature library.

use thiserror::Error;

use crate::{
    AccountKey, DeviceId, DeviceKey, EnvelopeDigest, InvalidManifest, InvalidRosterRecord,
    ManifestHash, PersonId, RosterEntry, RosterHash, RosterRecord, RosterSignature, Sequence,
    StreamId, SyncAccountId, VERSION, cut::check_order, device_cut_manifest_hash, manifest_hash,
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
    #[error("the entry adds an account that is already a current member")]
    DuplicateAccount,
    #[error("the entry adds a person ID that another account on the roster has or had")]
    DuplicatePerson,
    #[error("the entry adds a removed account again with another key or person ID")]
    IdentityChanged,
    #[error("the entry's epoch is not the roster epoch")]
    WrongEpoch,
    #[error("the entry removes the owner")]
    RemovesOwner,
    #[error("the entry removes an account that is not a current member")]
    NotCurrentMember,
    #[error("the removal's new epoch is not the roster epoch + 1")]
    WrongNewEpoch,
    #[error("a closed epoch has no cut, and the entry is not its cut")]
    CutMissing,
    #[error("the cut names an epoch that no removal closed")]
    NotClosed,
    #[error("the cut names an epoch that already has one")]
    CutRepeated,
    #[error("the device cut names an account that the roster has never listed")]
    DeviceCutAccount,
    #[error("the device cut names an account and device that already have one")]
    DeviceCutRepeated,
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

/// A member removed by a type `03` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RosterRemoval {
    pub account_id: SyncAccountId,
    /// The roster epoch from this entry on; the account's range closes at the
    /// epoch before it.
    pub new_epoch: u32,
    /// The entry that removed it.
    pub index: Sequence,
}

/// The cut of a closed epoch, from a type `04` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RosterCut {
    pub epoch: u32,
    /// The number of digests in its manifest.
    pub count: u64,
    pub manifest_hash: ManifestHash,
    /// The entry that made the cut.
    pub index: Sequence,
}

/// The device cut of one removed device, from a type `05` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RosterDeviceCut {
    pub account_id: SyncAccountId,
    pub device_id: DeviceId,
    /// The number of digests in its manifest.
    pub count: u64,
    pub manifest_hash: ManifestHash,
    /// The entry that made the cut.
    pub index: Sequence,
}

/// What one verified entry changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RosterChange {
    /// Type `01` or `02`.
    Added(RosterAccount),
    /// Type `03`.
    Removed(RosterRemoval),
    /// Type `04`.
    Cut(RosterCut),
    /// Type `05`.
    DeviceCut(RosterDeviceCut),
}

impl RosterChange {
    /// The entry that made the change.
    pub fn index(&self) -> Sequence {
        match self {
            Self::Added(account) => account.index,
            Self::Removed(removal) => removal.index,
            Self::Cut(cut) => cut.index,
            Self::DeviceCut(cut) => cut.index,
        }
    }
}

/// A range of key epochs in an account's membership, both ends included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MembershipRange {
    pub first: u32,
    /// `None` while the range is open: the account is a current member.
    pub last: Option<u32>,
}

impl MembershipRange {
    pub fn contains(&self, epoch: u32) -> bool {
        self.first <= epoch && self.last.is_none_or(|last| epoch <= last)
    }
}

/// A roster's verified entries, summarized: everything the next entry is
/// checked against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RosterChain {
    owner: SyncAccountId,
    stream: StreamId,
    head: Sequence,
    head_hash: RosterHash,
    /// Each account as an entry added it, in index order, the owner first.
    accounts: Vec<RosterAccount>,
    /// In index order.
    removals: Vec<RosterRemoval>,
    /// In index order.
    cuts: Vec<RosterCut>,
    /// In index order.
    device_cuts: Vec<RosterDeviceCut>,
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
            removals: Vec::new(),
            cuts: Vec::new(),
            device_cuts: Vec::new(),
        }
    }

    /// A roster from the state that an earlier verification stored: its head,
    /// the head entry's chain hash, and its accounts in index order, for a
    /// roster in which each entry adds one account. `None` if they cannot
    /// describe a verified roster. See [`RosterChain::resume_changes`] for
    /// one with removals.
    pub fn resume(
        owner: SyncAccountId,
        stream: StreamId,
        head: Sequence,
        head_hash: RosterHash,
        accounts: Vec<RosterAccount>,
    ) -> Option<Self> {
        let changes = accounts.into_iter().map(RosterChange::Added).collect();
        Self::resume_changes(owner, stream, head, head_hash, changes)
    }

    /// A roster from the state that an earlier verification stored: its head,
    /// the head entry's chain hash, and the change of every entry in index
    /// order. `None` if they cannot describe a verified roster: one change for
    /// each entry, and the first adds the owner.
    pub fn resume_changes(
        owner: SyncAccountId,
        stream: StreamId,
        head: Sequence,
        head_hash: RosterHash,
        changes: Vec<RosterChange>,
    ) -> Option<Self> {
        let in_order = changes
            .iter()
            .enumerate()
            .all(|(at, change)| change.index().get() == at as u64 + 1);
        let owner_first = changes.first().is_none_or(|first| {
            matches!(first, RosterChange::Added(account)
                if account.account_id == owner && account.account_key.sync_account_id() == owner)
        });
        let empty_at_zero = (head == Sequence::ZERO) == (head_hash == RosterHash::ZERO);
        if changes.len() as u64 != head.get() || !in_order || !owner_first || !empty_at_zero {
            return None;
        }
        let mut chain = Self::new(owner, stream);
        chain.head = head;
        chain.head_hash = head_hash;
        for change in changes {
            chain.record(change);
        }
        Some(chain)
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

    /// The roster epoch: the highest epoch named by an entry that adds or
    /// removes an account, or 0 before the first.
    pub fn epoch(&self) -> u32 {
        let added = self.accounts.iter().map(|account| account.epoch);
        let removed = self.removals.iter().map(|removal| removal.new_epoch);
        added.chain(removed).max().unwrap_or(0)
    }

    /// The accounts as their entries added them, in index order, the owner
    /// first. An account that was removed stays listed, and one added again
    /// is listed once for each entry that added it.
    pub fn accounts(&self) -> &[RosterAccount] {
        &self.accounts
    }

    /// The account as the first entry that added it, if the roster has ever
    /// listed it. Whether it is still a member is
    /// [`RosterChain::is_current_member`]'s.
    pub fn account(&self, account: &SyncAccountId) -> Option<&RosterAccount> {
        self.accounts
            .iter()
            .find(|listed| listed.account_id == *account)
    }

    /// The removals, in index order.
    pub fn removals(&self) -> &[RosterRemoval] {
        &self.removals
    }

    /// The cuts, in index order.
    pub fn cuts(&self) -> &[RosterCut] {
        &self.cuts
    }

    /// The cut of `epoch`, if the roster holds one.
    pub fn cut(&self, epoch: u32) -> Option<&RosterCut> {
        self.cuts.iter().find(|cut| cut.epoch == epoch)
    }

    /// The device cuts, in index order.
    pub fn device_cuts(&self) -> &[RosterDeviceCut] {
        &self.device_cuts
    }

    /// The device cut of `account`'s device `device`, if the roster holds one.
    pub fn device_cut(
        &self,
        account: &SyncAccountId,
        device: DeviceId,
    ) -> Option<&RosterDeviceCut> {
        self.device_cuts
            .iter()
            .find(|cut| cut.account_id == *account && cut.device_id == device)
    }

    /// The closed epoch that has no cut yet, if any: while there is one, the
    /// only entry that can follow is its cut.
    pub fn uncut_epoch(&self) -> Option<u32> {
        let closed = self.removals.last()?.new_epoch.checked_sub(1)?;
        self.cut(closed).is_none().then_some(closed)
    }

    /// The account's membership: the ranges of key epochs it was a member
    /// for, in order. Each entry that adds it opens a range at its epoch, and
    /// each removal closes the open one at the epoch before its new epoch.
    /// The owner's single range starts at 1 and never closes. Empty for an
    /// account that the roster has never listed.
    pub fn membership(&self, account: &SyncAccountId) -> Vec<MembershipRange> {
        if self.owner_key().is_some() && *account == self.owner {
            return vec![MembershipRange {
                first: 1,
                last: None,
            }];
        }
        let added = self
            .accounts
            .iter()
            .filter(|listed| listed.account_id == *account)
            .map(|listed| (listed.index, Some(listed.epoch), None));
        let removed = self
            .removals
            .iter()
            .filter(|removal| removal.account_id == *account)
            .map(|removal| (removal.index, None, Some(removal.new_epoch)));
        let mut changes: Vec<_> = added.chain(removed).collect();
        changes.sort_by_key(|(index, _, _)| *index);
        let mut ranges: Vec<MembershipRange> = Vec::new();
        for (_, opens, closes) in changes {
            if let Some(first) = opens {
                ranges.push(MembershipRange { first, last: None });
            }
            if let (Some(new_epoch), Some(open)) = (closes, ranges.last_mut()) {
                open.last = Some(new_epoch.saturating_sub(1));
            }
        }
        ranges
    }

    /// Whether the account's membership has an open range; the owner always
    /// does.
    pub fn is_current_member(&self, account: &SyncAccountId) -> bool {
        self.membership(account)
            .last()
            .is_some_and(|range| range.last.is_none())
    }

    /// Checks a fetched manifest against the roster's cut of `epoch`: its
    /// length, order, absence of repeats and hash.
    pub fn verify_manifest(
        &self,
        epoch: u32,
        digests: &[EnvelopeDigest],
    ) -> Result<(), InvalidManifest> {
        let cut = self.cut(epoch).ok_or(InvalidManifest::NoCut)?;
        if digests.len() as u64 != cut.count {
            return Err(InvalidManifest::Count);
        }
        check_order(digests)?;
        if manifest_hash(self.owner, self.stream, epoch, digests) != cut.manifest_hash {
            return Err(InvalidManifest::Hash);
        }
        Ok(())
    }

    /// Checks a fetched device cut manifest against the roster's device cut
    /// of `account`'s device `device`: its length, order, absence of repeats
    /// and hash.
    pub fn verify_device_cut_manifest(
        &self,
        account: &SyncAccountId,
        device: DeviceId,
        digests: &[EnvelopeDigest],
    ) -> Result<(), InvalidManifest> {
        let cut = self
            .device_cut(account, device)
            .ok_or(InvalidManifest::NoDeviceCut)?;
        if digests.len() as u64 != cut.count {
            return Err(InvalidManifest::Count);
        }
        check_order(digests)?;
        let hash = device_cut_manifest_hash(self.owner, self.stream, *account, device, digests);
        if hash != cut.manifest_hash {
            return Err(InvalidManifest::Hash);
        }
        Ok(())
    }

    /// Checks that `entry` can follow the head, and returns what it changes.
    /// Nothing changes; [`RosterChain::append`] also records it.
    pub fn verify_next(
        &self,
        entry: &RosterEntry,
        signers: &impl RosterSigners,
    ) -> Result<RosterChange, InvalidRosterEntry> {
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
                    _ => {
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
        let uncut = self.uncut_epoch();
        if uncut.is_some()
            && !matches!(record, RosterRecord::Cut { epoch, .. } if Some(epoch) == uncut)
        {
            return Err(InvalidRosterEntry::CutMissing);
        }
        let index = entry.index;
        match record {
            RosterRecord::Owner {
                account_key,
                person_id,
                epoch,
            } => Ok(RosterChange::Added(RosterAccount {
                account_id: self.owner,
                account_key,
                person_id,
                epoch,
                index,
            })),
            RosterRecord::Member {
                account_id,
                account_key,
                person_id,
                epoch,
            } => {
                if self.is_current_member(&account_id) {
                    return Err(InvalidRosterEntry::DuplicateAccount);
                }
                match self.account(&account_id) {
                    // Removed earlier: added again only as the same person.
                    Some(listed) => {
                        if listed.account_key != account_key || listed.person_id != person_id {
                            return Err(InvalidRosterEntry::IdentityChanged);
                        }
                    }
                    None => {
                        if self
                            .accounts
                            .iter()
                            .any(|listed| listed.person_id == person_id)
                        {
                            return Err(InvalidRosterEntry::DuplicatePerson);
                        }
                    }
                }
                if epoch != self.epoch() {
                    return Err(InvalidRosterEntry::WrongEpoch);
                }
                Ok(RosterChange::Added(RosterAccount {
                    account_id,
                    account_key,
                    person_id,
                    epoch,
                    index,
                }))
            }
            RosterRecord::Remove {
                account_id,
                new_epoch,
            } => {
                if account_id == self.owner {
                    return Err(InvalidRosterEntry::RemovesOwner);
                }
                if !self.is_current_member(&account_id) {
                    return Err(InvalidRosterEntry::NotCurrentMember);
                }
                if self.epoch().checked_add(1) != Some(new_epoch) {
                    return Err(InvalidRosterEntry::WrongNewEpoch);
                }
                Ok(RosterChange::Removed(RosterRemoval {
                    account_id,
                    new_epoch,
                    index,
                }))
            }
            RosterRecord::Cut {
                epoch,
                count,
                manifest_hash,
            } => {
                if uncut != Some(epoch) {
                    return Err(if self.cut(epoch).is_some() {
                        InvalidRosterEntry::CutRepeated
                    } else {
                        InvalidRosterEntry::NotClosed
                    });
                }
                Ok(RosterChange::Cut(RosterCut {
                    epoch,
                    count,
                    manifest_hash,
                    index,
                }))
            }
            RosterRecord::DeviceCut {
                account_id,
                device_id,
                count,
                manifest_hash,
            } => {
                // The owner is in `accounts`, from entry 1. A removed member
                // stays listed: its device's envelopes of earlier epochs stay
                // in the stream.
                if self.account(&account_id).is_none() {
                    return Err(InvalidRosterEntry::DeviceCutAccount);
                }
                if self.device_cut(&account_id, device_id).is_some() {
                    return Err(InvalidRosterEntry::DeviceCutRepeated);
                }
                Ok(RosterChange::DeviceCut(RosterDeviceCut {
                    account_id,
                    device_id,
                    count,
                    manifest_hash,
                    index,
                }))
            }
        }
    }

    /// Verifies `entry` as [`RosterChain::verify_next`] does and makes it the
    /// head.
    pub fn append(
        &mut self,
        entry: &RosterEntry,
        signers: &impl RosterSigners,
    ) -> Result<RosterChange, InvalidRosterEntry> {
        let change = self.verify_next(entry, signers)?;
        self.head_hash = entry
            .chain_hash()
            .map_err(|_| InvalidRosterEntry::Version(entry.v))?;
        self.head = entry.index;
        self.record(change);
        Ok(change)
    }

    fn record(&mut self, change: RosterChange) {
        match change {
            RosterChange::Added(account) => self.accounts.push(account),
            RosterChange::Removed(removal) => self.removals.push(removal),
            RosterChange::Cut(cut) => self.cuts.push(cut),
            RosterChange::DeviceCut(cut) => self.device_cuts.push(cut),
        }
    }
}
