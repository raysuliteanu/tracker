use std::{collections::HashMap, future::Future};

use thiserror::Error;
use tracker_proto::{
    AccountKey, Device, DeviceId, Entry, Envelope, Sequence, StreamId, StreamKind, SyncAccountId,
    WireOpId,
};

/// An account with its first device and empty keyring, created together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAccount {
    pub account_id: SyncAccountId,
    pub account_key: AccountKey,
    pub keyring_stream: StreamId,
    pub first_device: Device,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredAccount {
    pub account_key: AccountKey,
    pub keyring_stream: StreamId,
}

/// Whether a registration created a record or found the same one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Registered {
    Created,
    Existing,
}

/// One consistent view of a stream: its head, and entries after a cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamPage {
    pub kind: StreamKind,
    pub head: Sequence,
    /// The op at `head`, or `None` for an empty stream.
    pub head_op: Option<WireOpId>,
    pub entries: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum StorageError {
    /// A record with this ID exists with different keys. It is never replaced.
    #[error("the account or device exists with different keys")]
    IdentityConflict,
    #[error("the account does not exist")]
    NotFound,
    #[error("the stream's head is not the one the append expected")]
    HeadChanged,
    #[error("the stream has used every sequence number")]
    SequenceExhausted,
    #[error("envelope {index} repeats an op ID from earlier in the batch")]
    DuplicateOpId { index: usize },
    /// Details for the server's log. They must not reach a client.
    #[error("storage failed: {0}")]
    Backend(String),
}

/// What the relay stores. Every lookup is scoped to an account, so a record
/// of another account looks the same as a missing one.
///
/// Implementations assign sequence numbers in the database, so several server
/// instances can share one.
pub trait Storage: Send + Sync {
    /// Creates the account, its first device and its empty keyring stream in
    /// one transaction. Repeating it with the same values changes nothing.
    fn create_account(
        &self,
        account: &NewAccount,
    ) -> impl Future<Output = Result<Registered, StorageError>> + Send;

    fn account(
        &self,
        account: &SyncAccountId,
    ) -> impl Future<Output = Result<Option<StoredAccount>, StorageError>> + Send;

    /// A device ID is never rebound to a different key.
    fn register_device(
        &self,
        account: &SyncAccountId,
        device: &Device,
    ) -> impl Future<Output = Result<Registered, StorageError>> + Send;

    fn device(
        &self,
        account: &SyncAccountId,
        device: &DeviceId,
    ) -> impl Future<Output = Result<Option<Device>, StorageError>> + Send;

    /// Appends a batch atomically and returns one entry per envelope, in order.
    /// An envelope whose op ID the stream holds returns the stored entry, which
    /// is never replaced. New envelopes get consecutive sequence numbers, and a
    /// missing stream is created as a project stream. `if_head` must equal the
    /// head when the batch adds anything.
    fn append(
        &self,
        account: &SyncAccountId,
        stream: &StreamId,
        envelopes: &[Envelope],
        if_head: Option<Sequence>,
    ) -> impl Future<Output = Result<Vec<Entry>, StorageError>> + Send;

    /// Returns up to `limit` entries after `after`, or `None` for a missing
    /// stream.
    fn read(
        &self,
        account: &SyncAccountId,
        stream: &StreamId,
        after: Sequence,
        limit: u32,
    ) -> impl Future<Output = Result<Option<StreamPage>, StorageError>> + Send;
}

/// Rejects a batch that names one op twice, before anything is stored.
pub(crate) fn check_unique_op_ids(envelopes: &[Envelope]) -> Result<(), StorageError> {
    let mut seen = std::collections::HashSet::new();
    match envelopes
        .iter()
        .position(|envelope| !seen.insert(envelope.op_id))
    {
        Some(index) => Err(StorageError::DuplicateOpId { index }),
        None => Ok(()),
    }
}

/// What an append adds, decided before anything is written.
pub(crate) struct AppendPlan {
    /// One entry per envelope, in request order.
    pub entries: Vec<Entry>,
    /// The positions in `entries` that are new.
    pub new: Vec<usize>,
    /// The new head and its op, if the append adds anything.
    pub head: Option<(Sequence, WireOpId)>,
}

/// Applies the append rules that every backend shares. `existing` holds the
/// stream's entries for the batch's op IDs, read under the stream's lock.
pub(crate) fn plan_append(
    head: Sequence,
    envelopes: &[Envelope],
    existing: &HashMap<WireOpId, Entry>,
    if_head: Option<Sequence>,
) -> Result<AppendPlan, StorageError> {
    let adds = envelopes
        .iter()
        .any(|envelope| !existing.contains_key(&envelope.op_id));
    if adds && if_head.is_some_and(|expected| expected != head) {
        return Err(StorageError::HeadChanged);
    }
    let mut next = head;
    let mut plan = AppendPlan {
        entries: Vec::with_capacity(envelopes.len()),
        new: Vec::new(),
        head: None,
    };
    for envelope in envelopes {
        if let Some(entry) = existing.get(&envelope.op_id) {
            plan.entries.push(entry.clone());
            continue;
        }
        next = next.next().ok_or(StorageError::SequenceExhausted)?;
        plan.new.push(plan.entries.len());
        plan.entries.push(Entry {
            seq: next,
            envelope: envelope.clone(),
        });
        plan.head = Some((next, envelope.op_id));
    }
    Ok(plan)
}

/// Every `Sequence` fits, because it is at most `i64::MAX`.
pub(crate) fn to_db(sequence: Sequence) -> i64 {
    i64::try_from(sequence.get()).unwrap_or(i64::MAX)
}

pub(crate) fn from_db(value: i64) -> Result<Sequence, StorageError> {
    u64::try_from(value)
        .ok()
        .and_then(Sequence::new)
        .ok_or_else(|| StorageError::Backend("stored sequence out of range".to_owned()))
}

pub(crate) fn fixed<const N: usize>(bytes: Vec<u8>) -> Result<[u8; N], StorageError> {
    bytes
        .try_into()
        .map_err(|_| StorageError::Backend("stored value has the wrong length".to_owned()))
}

pub(crate) fn backend(error: impl std::fmt::Display) -> StorageError {
    StorageError::Backend(error.to_string())
}
