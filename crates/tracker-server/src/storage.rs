//! The relay's storage interface: accounts, devices, challenges, sessions and
//! streams of envelopes, as a trait with SQLite and Postgres implementations.
//! It stores ciphertext and routing metadata only.

use std::{collections::HashMap, future::Future};

use thiserror::Error;
use tracker_proto::{
    AccountKey, BundleKeys, BundleSignature, Certificate, Challenge, ChallengeRequest, Ciphertext,
    CutManifest, Device, DeviceCutManifest, DeviceId, DeviceKey, DeviceListChain, DeviceListChange,
    DeviceListEntry, DeviceListHash, DeviceListRecordBytes, DeviceListSignature, DeviceManifest,
    DeviceState, Entry, Envelope, EnvelopeDigest, Invitation, InvitationId, InvitationSignature,
    KemAlg, KemCiphertext, KemKeyHash, KeyBundle, KeyUpdate, KeyUpdateId, KeyUpdateSignature,
    ManifestHash, PersonId, RosterAccount, RosterChain, RosterChange, RosterCut, RosterDeviceCut,
    RosterEntry, RosterHash, RosterRecord, RosterRecordBytes, RosterRemoval, RosterSignature,
    Sequence, StreamId, StreamKind, SyncAccountId, WireOpId,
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

/// A challenge as issued: the original request, kept until it is used or
/// expires. Times are Unix seconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssuedChallenge {
    pub challenge: Challenge,
    pub request: ChallengeRequest,
    pub expires_at: u64,
}

/// The challenge that authorizes an action. Storage consumes it in the same
/// transaction as the action, so a challenge authorizes at most one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChallengeUse {
    pub challenge: Challenge,
    pub now: u64,
}

/// A bearer session. Only the token's SHA-256 digest is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewSession {
    pub token_digest: [u8; 32],
    pub account: SyncAccountId,
    pub device: DeviceId,
    pub expires_at: u64,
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

/// One consistent view of a roster: its head, and entries after a cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RosterPage {
    pub head: Sequence,
    pub entries: Vec<RosterEntry>,
}

/// One consistent view of a device list: its head, and entries after a cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceListPage {
    pub head: Sequence,
    pub entries: Vec<DeviceListEntry>,
}

/// Where a device stands on its account's device list
/// (docs/sync-wire-protocol.md, "What the relay refuses a device").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListStanding {
    /// The account has no device list, so nothing changes for its devices.
    NoList,
    /// The list has added the device; it is live, retired or removed.
    Listed(DeviceState),
    /// The account has a list that has not added the device.
    NotListed,
}

/// The limits that a roster append is checked against, in its transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RosterQuota {
    /// The owner's stored bytes, which roster entries count against.
    pub quota: Quota,
    /// The rosters an owner may have; creating one more is refused.
    pub max_rosters: u32,
}

/// The limits that a mailbox post is checked against, in its transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MailboxQuota {
    /// The sender's stored bytes, which invitations count against.
    pub quota: Quota,
    /// The invitations that one sender may have in mailboxes at once; posting
    /// one more is refused.
    pub max_invitations: u32,
}

/// The limits that a key update post is checked against, in its transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyUpdateQuota {
    /// The sender's stored bytes, which key updates count against.
    pub quota: Quota,
    /// The key updates that one sender may have waiting at once; posting one
    /// more is refused.
    pub max_key_updates: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum StorageError {
    /// A record with this ID exists with different keys, or a key bundle
    /// neither extends nor is extended by the stored one. It is never replaced.
    #[error("the account, device or key bundle exists with different keys")]
    IdentityConflict,
    #[error("the account does not exist")]
    NotFound,
    #[error("the stream's head is not the one the append expected")]
    HeadChanged,
    /// The account has used its stored bytes, its new ops for the hour, its
    /// devices, its rosters or its invitations.
    #[error("the account has used its quota")]
    QuotaExceeded,
    #[error("the stream has used every sequence number")]
    SequenceExhausted,
    /// Missing, expired or already used.
    #[error("the challenge is not valid")]
    InvalidChallenge,
    #[error("the invite code is not valid")]
    InvalidInvite,
    #[error("envelope {index} repeats an op ID from earlier in the batch")]
    DuplicateOpId { index: usize },
    /// The device list of the stream's owner changed after the push was
    /// checked against it; the caller checks the push again.
    #[error("the owner's device list changed while the push was checked")]
    DeviceListChanged,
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
    /// Stores a challenge, and removes challenges that expired before `now`.
    fn put_challenge(
        &self,
        challenge: &IssuedChallenge,
        now: u64,
    ) -> impl Future<Output = Result<(), StorageError>> + Send;

    /// The request of an unexpired, unused challenge.
    fn challenge(
        &self,
        challenge: &Challenge,
        now: u64,
    ) -> impl Future<Output = Result<Option<ChallengeRequest>, StorageError>> + Send;

    /// Creates the account, its first device and its empty keyring stream, and
    /// redeems `invite` (an invite code's SHA-256 digest), in one transaction
    /// that consumes the challenge. Repeating it with the same values changes
    /// nothing else and spends no invite.
    fn create_account(
        &self,
        account: &NewAccount,
        invite: Option<&[u8; 32]>,
        authorization: &ChallengeUse,
    ) -> impl Future<Output = Result<Registered, StorageError>> + Send;

    /// Adds an invite code by its SHA-256 digest.
    fn add_invite(
        &self,
        digest: &[u8; 32],
    ) -> impl Future<Output = Result<(), StorageError>> + Send;

    fn account(
        &self,
        account: &SyncAccountId,
    ) -> impl Future<Output = Result<Option<StoredAccount>, StorageError>> + Send;

    /// Adds a device, consuming the challenge. A device ID is never rebound to
    /// a different key.
    fn register_device(
        &self,
        account: &SyncAccountId,
        device: &Device,
        authorization: &ChallengeUse,
    ) -> impl Future<Output = Result<Registered, StorageError>> + Send;

    /// The account's devices in device ID order, after `after`.
    fn list_devices(
        &self,
        account: &SyncAccountId,
        after: Option<&DeviceId>,
        limit: u32,
    ) -> impl Future<Output = Result<Vec<Device>, StorageError>> + Send;

    /// Stores a session for an enrolled device, consuming the challenge.
    fn create_session(
        &self,
        session: &NewSession,
        authorization: &ChallengeUse,
    ) -> impl Future<Output = Result<(), StorageError>> + Send;

    /// The account and device of an unexpired session.
    fn session(
        &self,
        token_digest: &[u8; 32],
        now: u64,
    ) -> impl Future<Output = Result<Option<(SyncAccountId, DeviceId)>, StorageError>> + Send;

    /// The device with its certificate. A device that only a device list
    /// enrolled has none, and is not returned.
    fn device(
        &self,
        account: &SyncAccountId,
        device: &DeviceId,
    ) -> impl Future<Output = Result<Option<Device>, StorageError>> + Send;

    /// The key of an enrolled device, whether a certificate or a device list
    /// enrolled it.
    fn device_key(
        &self,
        account: &SyncAccountId,
        device: &DeviceId,
    ) -> impl Future<Output = Result<Option<DeviceKey>, StorageError>> + Send;

    /// The verified state of `account`'s device list, or `None` if it has
    /// none or the account does not exist.
    fn device_list(
        &self,
        account: &SyncAccountId,
    ) -> impl Future<Output = Result<Option<DeviceListChain>, StorageError>> + Send;

    /// Up to `limit` device list entries after index `after`, with the head
    /// they were read with, or `None` if the account has no list.
    fn device_list_page(
        &self,
        account: &SyncAccountId,
        after: Sequence,
        limit: u32,
    ) -> impl Future<Output = Result<Option<DeviceListPage>, StorageError>> + Send;

    /// The stored device list entry at `index`, as received.
    fn device_list_entry(
        &self,
        account: &SyncAccountId,
        index: Sequence,
    ) -> impl Future<Output = Result<Option<DeviceListEntry>, StorageError>> + Send;

    /// Where `device` stands on `account`'s device list.
    fn device_standing(
        &self,
        account: &SyncAccountId,
        device: &DeviceId,
    ) -> impl Future<Output = Result<ListStanding, StorageError>> + Send;

    /// Appends `entry`, which the caller has verified against the list at
    /// head `entry.index - 1`, and returns the entry stored at its index
    /// (docs/sync-wire-protocol.md, "Device list checks"). In one
    /// transaction: an entry byte-identical to the stored one at its index
    /// changes nothing; otherwise the head must still be `entry.index - 1`
    /// (`HeadChanged`). The entry's bytes are charged to the account's stored
    /// bytes under `quota` (`QuotaExceeded`).
    ///
    /// An entry that adds a device enrolls it if the relay does not know it,
    /// with the key it gives; a device ID bound to another key, or a key
    /// enrolled under another account, is `IdentityConflict`. An entry that
    /// removes or retires a device ends its sessions. An entry that removes
    /// a device needs, in the same transaction, a stored device manifest
    /// whose count and hash are the entry's, listing every envelope whose
    /// `device` is that device in every stream the account owns, unless
    /// `check` is [`RemovalCheck::Returned`]; otherwise it is `HeadChanged`.
    /// A missing account is `NotFound`.
    fn append_device_list(
        &self,
        entry: &DeviceListEntry,
        check: RemovalCheck,
        quota: Quota,
    ) -> impl Future<Output = Result<DeviceListEntry, StorageError>> + Send;

    /// Appends a batch to `account`'s `stream` atomically and returns one
    /// entry per envelope, in order. An envelope whose op ID the stream holds
    /// returns the stored entry, which is never replaced. New envelopes get
    /// consecutive sequence numbers, and a missing stream is created as a
    /// project stream. `if_head` must equal the head when the batch adds
    /// anything.
    ///
    /// New entries are charged at `now` as `charge` says: their bytes to
    /// `account`, which owns the stream, and their number to the pusher. A
    /// refused append stores nothing.
    fn append_charged(
        &self,
        account: &SyncAccountId,
        stream: &StreamId,
        envelopes: &[Envelope],
        if_head: Option<Sequence>,
        charge: Charge,
        now: u64,
    ) -> impl Future<Output = Result<Vec<Entry>, StorageError>> + Send;

    /// [`Storage::append_charged`], pushed by the account that owns the stream:
    /// every charge is the account's own, under `quota`.
    fn append(
        &self,
        account: &SyncAccountId,
        stream: &StreamId,
        envelopes: &[Envelope],
        if_head: Option<Sequence>,
        quota: Quota,
        now: u64,
    ) -> impl Future<Output = Result<Vec<Entry>, StorageError>> + Send {
        let charge = Charge {
            pusher: *account,
            quota,
            max_stream_bytes: None,
            roster_head: None,
            device_list_head: None,
        };
        self.append_charged(account, stream, envelopes, if_head, charge, now)
    }

    /// The account's streams in stream ID order, after `after`.
    fn list_streams(
        &self,
        account: &SyncAccountId,
        after: Option<&StreamId>,
        limit: u32,
    ) -> impl Future<Output = Result<Vec<tracker_proto::Stream>, StorageError>> + Send;

    /// The op ID of the entry at `seq`, to check a client's cursor.
    fn op_at(
        &self,
        account: &SyncAccountId,
        stream: &StreamId,
        seq: Sequence,
    ) -> impl Future<Output = Result<Option<WireOpId>, StorageError>> + Send;

    /// Returns up to `limit` entries after `after`, or `None` for a missing
    /// stream.
    fn read(
        &self,
        account: &SyncAccountId,
        stream: &StreamId,
        after: Sequence,
        limit: u32,
    ) -> impl Future<Output = Result<Option<StreamPage>, StorageError>> + Send;

    /// Stores `bundle` as its account's key bundle if it is the first or
    /// extends the stored one, and returns the bundle held afterwards: the
    /// stored one, unchanged, if it is the same as or extends `bundle`. Any
    /// other bundle is `IdentityConflict`. Growth is charged to the account's
    /// stored bytes under `quota`. Decided and written in one transaction, so
    /// concurrent puts by devices of the account cannot both replace it.
    ///
    /// The caller has verified the bundle's chain; storage compares keys only.
    fn put_key_bundle(
        &self,
        bundle: &KeyBundle,
        quota: Quota,
    ) -> impl Future<Output = Result<KeyBundle, StorageError>> + Send;

    /// The account's key bundle, with its stored account key.
    fn key_bundle(
        &self,
        account: &SyncAccountId,
    ) -> impl Future<Output = Result<Option<KeyBundle>, StorageError>> + Send;

    /// Adds a device from its certified record, with no challenge: for repair.
    /// The account must exist (`NotFound`). The same record again is
    /// `Existing`; another key for the device ID, or a key already enrolled
    /// under another account, is `IdentityConflict`; a new device beyond
    /// `max_devices` for the account is `QuotaExceeded`. The caller has
    /// verified the certificate.
    fn register_device_record(
        &self,
        account: &SyncAccountId,
        device: &Device,
        max_devices: u32,
    ) -> impl Future<Output = Result<Registered, StorageError>> + Send;

    /// Whether `account` is a current member of a roster, counting its owner,
    /// that has ever listed `other`. The device routes of another account are
    /// open to such co-members, so a current member reaches the devices of a
    /// removed one; a removed account reaches only the owner's devices, for
    /// reading (`owner_has_listed`).
    fn are_co_members(
        &self,
        account: &SyncAccountId,
        other: &SyncAccountId,
    ) -> impl Future<Output = Result<bool, StorageError>> + Send;

    /// Whether some roster of `owner` has ever listed `account`, removed or
    /// not. Such an account may look up `owner`'s devices, and no one
    /// else's, to verify the roster it may read: a removed member then
    /// verifies a removal signed by an owner device it never stored.
    fn owner_has_listed(
        &self,
        owner: &SyncAccountId,
        account: &SyncAccountId,
    ) -> impl Future<Output = Result<bool, StorageError>> + Send;

    /// The verified state of `owner`'s roster for project `stream`, or `None`
    /// if it has none.
    fn roster(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
    ) -> impl Future<Output = Result<Option<RosterChain>, StorageError>> + Send;

    /// Up to `limit` roster entries after index `after`, with the head they
    /// were read with, or `None` if there is no roster.
    fn roster_page(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
        after: Sequence,
        limit: u32,
    ) -> impl Future<Output = Result<Option<RosterPage>, StorageError>> + Send;

    /// The stored roster entry at `index`, as received.
    fn roster_entry(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
        index: Sequence,
    ) -> impl Future<Output = Result<Option<RosterEntry>, StorageError>> + Send;

    /// Whether `owner`'s roster for `stream` has ever listed `account`,
    /// removed or not; the owner is listed once the roster exists.
    fn roster_lists(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
        account: &SyncAccountId,
    ) -> impl Future<Output = Result<bool, StorageError>> + Send;

    /// Whether `owner`'s roster for `stream` lists `account` as a current
    /// member: listed, and not removed since it was last added. The owner
    /// always is, once the roster exists.
    fn is_current_member(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
        account: &SyncAccountId,
    ) -> impl Future<Output = Result<bool, StorageError>> + Send;

    /// Appends `entry`, which the caller has verified against the roster at
    /// head `entry.index - 1`, and returns the entry stored at its index. In
    /// one transaction: an entry byte-identical to the stored one at its
    /// index changes nothing; otherwise the head must still be
    /// `entry.index - 1` (`HeadChanged`). The entry's bytes are charged to the
    /// owner's stored bytes, and entry 1 creates a roster only within
    /// `limits.max_rosters` (`QuotaExceeded` for either).
    ///
    /// An entry that removes an account closes its membership, and deletes
    /// the invitation and the key updates that the owner left it for the
    /// project, releasing their bytes from the owner's.
    ///
    /// An entry that cuts an epoch needs, in the same transaction, a stored
    /// manifest for that epoch whose count and hash are the cut's, listing
    /// every envelope of that epoch that the stream holds; otherwise it is
    /// `HeadChanged`, and the owner's device builds the manifest again.
    ///
    /// A device cut needs, in the same transaction, a stored device cut
    /// manifest whose count and hash are the cut's, listing every envelope
    /// in the stream whose `device` is the cut's device and whose signature
    /// verifies under the key that [`Storage::roster_devices`] gives that
    /// device of the cut's account; otherwise it is `HeadChanged`.
    ///
    /// With `check` [`RemovalCheck::Returned`], a cut or device cut needs
    /// only the stored manifest with its count and hash.
    fn append_roster(
        &self,
        entry: &RosterEntry,
        check: RemovalCheck,
        limits: RosterQuota,
    ) -> impl Future<Output = Result<RosterEntry, StorageError>> + Send;

    /// Stores `manifest`, whose hash the caller computed as `hash`, under its
    /// owner, stream and epoch (docs/sync-wire-protocol.md, "Cut manifests").
    /// In one transaction, by the roster's state: before the roster holds the
    /// cut of that epoch, the manifest replaces any stored one; once it does,
    /// the manifest must have the cut's count and hash (`IdentityConflict`
    /// otherwise), and is stored only if it was lost. A missing roster is
    /// `NotFound`. The change in bytes is charged to the owner under `quota`.
    /// The caller has checked that the bearer may put it.
    fn put_cut_manifest(
        &self,
        manifest: &CutManifest,
        hash: ManifestHash,
        quota: Quota,
    ) -> impl Future<Output = Result<(), StorageError>> + Send;

    /// The number of digests in the stored manifest of `epoch`, and up to
    /// `limit` of them after the first `after`, or `None` if none is stored.
    fn cut_page(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
        epoch: u32,
        after: u64,
        limit: u32,
    ) -> impl Future<Output = Result<Option<(u64, Vec<EnvelopeDigest>)>, StorageError>> + Send;

    /// Every digest of the stored manifest of `epoch`, in order, or `None` if
    /// none is stored.
    fn cut_digests(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
        epoch: u32,
    ) -> impl Future<Output = Result<Option<Vec<EnvelopeDigest>>, StorageError>> + Send;

    /// Stores `manifest`, whose hash the caller computed as `hash`, under its
    /// account and device (docs/sync-wire-protocol.md, "Manifests"). In one
    /// transaction, by the account's device list: before the list removes
    /// the device, the manifest replaces any stored one; once it does, the
    /// manifest must have the removal's count and hash (`IdentityConflict`
    /// otherwise), and is stored only if it was lost. A missing account is
    /// `NotFound`. The change in bytes is charged to the account under
    /// `quota`. The caller has checked that the bearer may put it.
    fn put_device_manifest(
        &self,
        manifest: &DeviceManifest,
        hash: ManifestHash,
        quota: Quota,
    ) -> impl Future<Output = Result<(), StorageError>> + Send;

    /// The number of digests in the stored device manifest of `account`'s
    /// `device`, and up to `limit` of them after the first `after`, or `None`
    /// if none is stored.
    fn device_manifest_page(
        &self,
        account: &SyncAccountId,
        device: &DeviceId,
        after: u64,
        limit: u32,
    ) -> impl Future<Output = Result<Option<(u64, Vec<EnvelopeDigest>)>, StorageError>> + Send;

    /// Every digest of the stored device manifest of `account`'s `device`, in
    /// order, or `None` if none is stored.
    fn device_manifest_digests(
        &self,
        account: &SyncAccountId,
        device: &DeviceId,
    ) -> impl Future<Output = Result<Option<Vec<EnvelopeDigest>>, StorageError>> + Send;

    /// Stores `manifest`, whose hash the caller computed as `hash`, under its
    /// owner, stream, account and device, as [`Storage::put_cut_manifest`]
    /// does with the roster's device cut of that account and device in place
    /// of the cut of an epoch. A missing roster is `NotFound`. The change in
    /// bytes is charged to the owner.
    fn put_device_cut_manifest(
        &self,
        manifest: &DeviceCutManifest,
        hash: ManifestHash,
        quota: Quota,
    ) -> impl Future<Output = Result<(), StorageError>> + Send;

    /// As [`Storage::device_manifest_page`], for the device cut manifest of
    /// `account`'s `device` in `owner`'s `stream`.
    fn device_cut_page(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
        account: &SyncAccountId,
        device: &DeviceId,
        after: u64,
        limit: u32,
    ) -> impl Future<Output = Result<Option<(u64, Vec<EnvelopeDigest>)>, StorageError>> + Send;

    /// As [`Storage::device_manifest_digests`], for the device cut manifest
    /// of `account`'s `device` in `owner`'s `stream`.
    fn device_cut_digests(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
        account: &SyncAccountId,
        device: &DeviceId,
    ) -> impl Future<Output = Result<Option<Vec<EnvelopeDigest>>, StorageError>> + Send;

    /// Leaves `update` for its recipient and returns the key update held
    /// afterwards (docs/sync-wire-protocol.md, "Key updates"). One is kept for
    /// each sender, stream, recipient and epoch: a stored one with the same ID
    /// is returned unchanged, and one with another ID is replaced. An ID that
    /// the recipient holds for another key update is `IdentityConflict`. A
    /// missing sender or recipient, or a recipient that the sender's roster
    /// for the stream has removed, is `NotFound`: the removal may have been
    /// stored after the caller checked membership.
    ///
    /// In one transaction, the change in bytes is charged to the sender under
    /// `limits.quota`, and a new key update is admitted only within
    /// `limits.max_key_updates` of the sender (`QuotaExceeded` for either).
    fn post_key_update(
        &self,
        update: &KeyUpdate,
        limits: KeyUpdateQuota,
    ) -> impl Future<Output = Result<KeyUpdate, StorageError>> + Send;

    /// Up to `limit` key updates held for `account`, in ID order, after
    /// `after`.
    fn key_updates(
        &self,
        account: &SyncAccountId,
        after: Option<&KeyUpdateId>,
        limit: u32,
    ) -> impl Future<Output = Result<Vec<KeyUpdate>, StorageError>> + Send;

    /// Removes the key update with `id` held for `account`, if there is one,
    /// and releases its bytes from its sender's usage.
    fn delete_key_update(
        &self,
        account: &SyncAccountId,
        id: &KeyUpdateId,
    ) -> impl Future<Output = Result<(), StorageError>> + Send;

    /// Puts `invitation` in its recipient's mailbox and returns the invitation
    /// held there afterwards (docs/sync-wire-protocol.md, "Mailbox"). The
    /// mailbox keeps one invitation for each sender, stream and recipient: a
    /// stored one with the same ID is returned unchanged, and one with another
    /// ID is replaced. An ID that the recipient's mailbox holds for another
    /// sender or stream is `IdentityConflict`, so an ID names one invitation
    /// in a mailbox. A missing sender or recipient is `NotFound`.
    ///
    /// In one transaction, the change in bytes is charged to the sender under
    /// `limits.quota`, and a new invitation is admitted only within
    /// `limits.max_invitations` of the sender (`QuotaExceeded` for either).
    /// The caller has checked that the sender may post it; a recipient that
    /// the sender's roster for the stream has removed since is `NotFound`.
    fn post_invitation(
        &self,
        invitation: &Invitation,
        limits: MailboxQuota,
    ) -> impl Future<Output = Result<Invitation, StorageError>> + Send;

    /// Up to `limit` invitations in `account`'s mailbox, in ID order, after
    /// `after`.
    fn mailbox(
        &self,
        account: &SyncAccountId,
        after: Option<&InvitationId>,
        limit: u32,
    ) -> impl Future<Output = Result<Vec<Invitation>, StorageError>> + Send;

    /// The keys of the devices with ID `device` of the accounts that
    /// `owner`'s roster for `stream` has listed, with their accounts: the
    /// envelope signers that the shared-stream push rule tries
    /// (docs/sync-wire-protocol.md, "Push checks"). An account with a device
    /// list has the devices that its list has added, whatever their state
    /// now; one with no list has its enrolled devices with a certificate.
    fn roster_devices(
        &self,
        owner: &SyncAccountId,
        stream: &StreamId,
        device: &DeviceId,
    ) -> impl Future<Output = Result<Vec<(SyncAccountId, DeviceKey)>, StorageError>> + Send;

    /// Removes the invitation with `id` from `account`'s mailbox, if there is
    /// one, and releases its bytes from its sender's usage.
    fn delete_invitation(
        &self,
        account: &SyncAccountId,
        id: &InvitationId,
    ) -> impl Future<Output = Result<(), StorageError>> + Send;
}

/// The bytes a stored invitation counts against its sender: what is kept
/// beside the sender, recipient and stream, which place it.
pub(crate) fn invitation_bytes(invitation: &Invitation) -> u64 {
    // ID, alg, device, key encapsulation, ciphertext and signature.
    (32 + 1 + 16 + invitation.kem_ct.as_bytes().len() + invitation.ciphertext.as_bytes().len() + 64)
        as u64
}

/// The bytes a stored key update counts against its sender: what is kept
/// beside the sender, recipient and stream, which place it.
pub(crate) fn key_update_bytes(update: &KeyUpdate) -> u64 {
    // ID, epoch, alg, key hash, device, key encapsulation, ciphertext and
    // signature.
    (32 + 4
        + 1
        + 32
        + 16
        + update.kem_ct.as_bytes().len()
        + update.ciphertext.as_bytes().len()
        + 64) as u64
}

/// A key update from its stored columns: `v`, `alg`, `epoch`, then sender,
/// recipient, stream, ID, key hash, device, key encapsulation, ciphertext and
/// signature.
pub(crate) fn stored_key_update(
    v: i64,
    alg: i64,
    epoch: i64,
    columns: [Vec<u8>; 9],
) -> Result<KeyUpdate, StorageError> {
    let [
        from,
        to,
        stream,
        id,
        kem_key,
        device,
        kem_ct,
        ciphertext,
        sig,
    ] = columns;
    Ok(KeyUpdate {
        v: u32::try_from(v).map_err(backend)?,
        id: KeyUpdateId::from_bytes(fixed(id)?),
        from: SyncAccountId::from_bytes(fixed(from)?),
        to: SyncAccountId::from_bytes(fixed(to)?),
        stream: StreamId::from_bytes(fixed(stream)?),
        epoch: u32::try_from(epoch).map_err(backend)?,
        alg: u8::try_from(alg)
            .ok()
            .and_then(KemAlg::new)
            .ok_or_else(|| backend("stored key update has an invalid alg"))?,
        kem_key: KemKeyHash::from_bytes(fixed(kem_key)?),
        device: DeviceId::from_bytes(fixed(device)?),
        kem_ct: KemCiphertext::try_from(kem_ct).map_err(backend)?,
        ciphertext: Ciphertext::try_from(ciphertext).map_err(backend)?,
        sig: KeyUpdateSignature::from_bytes(fixed(sig)?),
    })
}

/// The bytes a stored manifest of `count` digests counts against its owner:
/// the digests and the hash.
pub(crate) fn manifest_bytes(count: u64) -> u64 {
    count.saturating_mul(32).saturating_add(32)
}

/// A manifest's digests as stored: one after another, 32 bytes each.
pub(crate) fn digests_to_db(digests: &[EnvelopeDigest]) -> Vec<u8> {
    digests
        .iter()
        .flat_map(|digest| *digest.as_bytes())
        .collect()
}

pub(crate) fn digests_from_db(bytes: &[u8]) -> Result<Vec<EnvelopeDigest>, StorageError> {
    let (digests, rest) = bytes.as_chunks::<32>();
    if !rest.is_empty() {
        return Err(backend("stored manifest has a partial digest"));
    }
    Ok(digests
        .iter()
        .map(|digest| EnvelopeDigest::from_bytes(*digest))
        .collect())
}

/// A stored manifest as read: its hash, and its digests as stored.
pub(crate) type StoredManifest = (Vec<u8>, Vec<u8>);

/// The digests of the manifest stored for a cut, if its count and hash are
/// the cut's: the ones that a cut may be taken on. `stored` is the stored
/// manifest's hash and digests.
pub(crate) fn manifest_for_cut(
    stored: Option<StoredManifest>,
    cut: &RosterCut,
) -> Result<Vec<EnvelopeDigest>, StorageError> {
    manifest_matching(stored, cut.count, &cut.manifest_hash)
}

/// The digests of a stored manifest, if its count and hash are a signed
/// record's: a cut's, a device cut's or a device removal's. Otherwise
/// `HeadChanged`, so that the device puts the manifest or builds it again.
pub(crate) fn manifest_matching(
    stored: Option<StoredManifest>,
    count: u64,
    manifest_hash: &ManifestHash,
) -> Result<Vec<EnvelopeDigest>, StorageError> {
    let Some((hash, digests)) = stored else {
        return Err(StorageError::HeadChanged);
    };
    let digests = digests_from_db(&digests)?;
    if digests.len() as u64 != count || hash.as_slice() != manifest_hash.as_bytes() {
        return Err(StorageError::HeadChanged);
    }
    Ok(digests)
}

/// Whether `envelope`, of `owner`'s stream, carries a valid signature by
/// `key`.
pub(crate) fn signed_by(owner: SyncAccountId, envelope: &Envelope, key: &DeviceKey) -> bool {
    let Ok(header) = envelope.header(owner) else {
        return false;
    };
    ed25519_dalek::VerifyingKey::from_bytes(key.as_bytes())
        .and_then(|key| {
            key.verify_strict(
                &header.signature_frame(&envelope.ciphertext),
                &ed25519_dalek::Signature::from_bytes(envelope.sig.as_bytes()),
            )
        })
        .is_ok()
}

/// What a put of a device manifest or a device cut manifest does, decided
/// against the record that signs it, if one is stored, and the stored
/// manifest's hash and count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ManifestPut {
    /// Nothing changes: the stored manifest is the one put.
    Keep,
    /// The manifest is stored in place of one that counted `released` bytes.
    Store { released: u64 },
}

/// Applies the put rules of "Cut manifests" and "Manifests" in
/// docs/sync-wire-protocol.md: before the signed record, a put replaces the
/// stored manifest; after it, a put must equal the record's count and hash,
/// and stores the manifest only if it was lost.
pub(crate) fn plan_manifest_put(
    signed: Option<(u64, ManifestHash)>,
    stored: Option<&(Vec<u8>, i64)>,
    count: u64,
    hash: &ManifestHash,
) -> Result<ManifestPut, StorageError> {
    match signed {
        Some((signed_count, signed_hash)) if signed_count != count || signed_hash != *hash => {
            return Err(StorageError::IdentityConflict);
        }
        Some(_) if stored.is_some() => return Ok(ManifestPut::Keep),
        _ => {}
    }
    if stored.is_some_and(|(stored, _)| stored.as_slice() == hash.as_bytes()) {
        return Ok(ManifestPut::Keep);
    }
    Ok(ManifestPut::Store {
        released: stored.map_or(0, |(_, count)| manifest_bytes(count_from_db(*count))),
    })
}

/// Refuses a cut while the stream holds an envelope of its epoch that its
/// manifest's `digests` lack.
pub(crate) fn check_listed(
    digests: &[EnvelopeDigest],
    owner: SyncAccountId,
    envelope: &Envelope,
) -> Result<(), StorageError> {
    let digest = envelope.digest(owner).map_err(backend)?;
    if digests.binary_search(&digest).is_err() {
        return Err(StorageError::HeadChanged);
    }
    Ok(())
}

/// Stored bytes after replacing `released` bytes with `added`, or
/// `QuotaExceeded` if they grow past `quota`.
pub(crate) fn recharge_bytes(
    stored: u64,
    released: u64,
    added: u64,
    quota: Quota,
) -> Result<u64, StorageError> {
    if added > released {
        charge_bytes(stored, added - released, quota)
    } else {
        Ok(stored.saturating_sub(released - added))
    }
}

/// An invitation from its stored columns: `v`, `alg`, then sender, recipient,
/// stream, ID, device, key encapsulation, ciphertext and signature.
pub(crate) fn stored_invitation(
    v: i64,
    alg: i64,
    columns: [Vec<u8>; 8],
) -> Result<Invitation, StorageError> {
    let [from, to, stream, id, device, kem_ct, ciphertext, sig] = columns;
    Ok(Invitation {
        v: u32::try_from(v).map_err(backend)?,
        id: InvitationId::from_bytes(fixed(id)?),
        from: SyncAccountId::from_bytes(fixed(from)?),
        to: SyncAccountId::from_bytes(fixed(to)?),
        stream: StreamId::from_bytes(fixed(stream)?),
        alg: u8::try_from(alg)
            .ok()
            .and_then(KemAlg::new)
            .ok_or_else(|| backend("stored invitation has an invalid alg"))?,
        device: DeviceId::from_bytes(fixed(device)?),
        kem_ct: KemCiphertext::try_from(kem_ct).map_err(backend)?,
        ciphertext: Ciphertext::try_from(ciphertext).map_err(backend)?,
        sig: InvitationSignature::from_bytes(fixed(sig)?),
    })
}

/// The bytes a stored roster entry counts against its owner: what is kept
/// beside the owner and stream, which name the roster.
pub(crate) fn roster_entry_bytes(entry: &RosterEntry) -> u64 {
    // Index, prev, device, record and signature.
    (8 + 32 + 16 + entry.record.as_bytes().len() + 64) as u64
}

/// A roster entry from its stored columns: `v`, index, prev, device, record
/// and signature.
pub(crate) fn stored_roster_entry(
    owner: SyncAccountId,
    stream: StreamId,
    v: i64,
    index: i64,
    columns: [Vec<u8>; 4],
) -> Result<RosterEntry, StorageError> {
    let [prev, device, record, sig] = columns;
    Ok(RosterEntry {
        v: u32::try_from(v).map_err(backend)?,
        owner,
        stream,
        index: from_db(index)?,
        prev: RosterHash::from_bytes(fixed(prev)?),
        device: DeviceId::from_bytes(fixed(device)?),
        record: RosterRecordBytes::try_from(record).map_err(backend)?,
        sig: RosterSignature::from_bytes(fixed(sig)?),
    })
}

/// What a stored roster entry changed. The relay verified it before storing
/// it, so a record it cannot read is a backend fault.
pub(crate) fn roster_change(
    owner: SyncAccountId,
    entry: &RosterEntry,
) -> Result<RosterChange, StorageError> {
    let index = entry.index;
    Ok(match entry.record().map_err(backend)? {
        RosterRecord::Owner {
            account_key,
            person_id,
            epoch,
        } => RosterChange::Added(RosterAccount {
            account_id: owner,
            account_key,
            person_id,
            epoch,
            index,
        }),
        RosterRecord::Member {
            account_id,
            account_key,
            person_id,
            epoch,
        } => RosterChange::Added(RosterAccount {
            account_id,
            account_key,
            person_id,
            epoch,
            index,
        }),
        RosterRecord::Remove {
            account_id,
            new_epoch,
        } => RosterChange::Removed(RosterRemoval {
            account_id,
            new_epoch,
            index,
        }),
        RosterRecord::Cut {
            epoch,
            count,
            manifest_hash,
        } => RosterChange::Cut(RosterCut {
            epoch,
            count,
            manifest_hash,
            index,
        }),
        RosterRecord::DeviceCut {
            account_id,
            device_id,
            count,
            manifest_hash,
        } => RosterChange::DeviceCut(RosterDeviceCut {
            account_id,
            device_id,
            count,
            manifest_hash,
            index,
        }),
    })
}

/// The epoch that a change names toward the stored roster epoch, which is
/// the highest one named: 0 for a cut, which names none.
pub(crate) fn roster_epoch(change: &RosterChange) -> u32 {
    match change {
        RosterChange::Added(added) => added.epoch,
        RosterChange::Removed(removal) => removal.new_epoch,
        RosterChange::Cut(_) | RosterChange::DeviceCut(_) => 0,
    }
}

/// The stored state of a roster, resumed from its head and its entries in
/// index order; inconsistent state is a backend fault.
pub(crate) fn resumed_roster(
    owner: SyncAccountId,
    stream: StreamId,
    head: i64,
    head_hash: Vec<u8>,
    entries: &[RosterEntry],
) -> Result<RosterChain, StorageError> {
    let changes = entries
        .iter()
        .map(|entry| roster_change(owner, entry))
        .collect::<Result<_, _>>()?;
    RosterChain::resume_changes(
        owner,
        stream,
        from_db(head)?,
        RosterHash::from_bytes(fixed(head_hash)?),
        changes,
    )
    .ok_or_else(|| backend("stored roster is inconsistent"))
}

/// The bytes a stored device list entry counts against its account: what is
/// kept beside the account, which names the list.
pub(crate) fn device_list_entry_bytes(entry: &DeviceListEntry) -> u64 {
    // Index, prev, record and signature.
    (8 + 32 + entry.record.as_bytes().len() + 64) as u64
}

/// A device list entry from its stored columns: `v`, index, prev, record and
/// signature.
pub(crate) fn stored_device_list_entry(
    account: SyncAccountId,
    v: i64,
    index: i64,
    columns: [Vec<u8>; 3],
) -> Result<DeviceListEntry, StorageError> {
    let [prev, record, sig] = columns;
    Ok(DeviceListEntry {
        v: u32::try_from(v).map_err(backend)?,
        account,
        index: from_db(index)?,
        prev: DeviceListHash::from_bytes(fixed(prev)?),
        record: DeviceListRecordBytes::try_from(record).map_err(backend)?,
        sig: DeviceListSignature::from_bytes(fixed(sig)?),
    })
}

/// What a stored device list entry changed. The relay verified it before
/// storing it, so a record it cannot read is a backend fault.
pub(crate) fn device_list_change(
    entry: &DeviceListEntry,
) -> Result<DeviceListChange, StorageError> {
    Ok(DeviceListChange {
        index: entry.index,
        record: entry.record().map_err(backend)?,
    })
}

/// The stored state of a device list, resumed from its head and its entries
/// in index order; inconsistent state is a backend fault.
pub(crate) fn resumed_device_list(
    account_key: AccountKey,
    head: i64,
    head_hash: Vec<u8>,
    entries: &[DeviceListEntry],
) -> Result<DeviceListChain, StorageError> {
    let changes = entries
        .iter()
        .map(device_list_change)
        .collect::<Result<_, _>>()?;
    DeviceListChain::resume(
        account_key,
        from_db(head)?,
        DeviceListHash::from_bytes(fixed(head_hash)?),
        changes,
    )
    .ok_or_else(|| backend("stored device list is inconsistent"))
}

pub(crate) fn state_name(state: DeviceState) -> &'static str {
    match state {
        DeviceState::Live => "live",
        DeviceState::Retired => "retired",
        DeviceState::Removed => "removed",
    }
}

/// A device's standing from whether its account has a list and the state
/// stored for it there.
pub(crate) fn standing_from(
    has_list: bool,
    state: Option<&str>,
) -> Result<ListStanding, StorageError> {
    Ok(match (has_list, state) {
        (false, _) => ListStanding::NoList,
        (true, None) => ListStanding::NotListed,
        (true, Some("live")) => ListStanding::Listed(DeviceState::Live),
        (true, Some("retired")) => ListStanding::Listed(DeviceState::Retired),
        (true, Some("removed")) => ListStanding::Listed(DeviceState::Removed),
        (true, Some(other)) => {
            return Err(StorageError::Backend(format!(
                "unknown device state {other}"
            )));
        }
    })
}

/// A device that only a device list enrolled has no certificate; it is
/// stored as no bytes, so that the column stays required.
pub(crate) const NO_CERTIFICATE: &[u8] = &[];

/// A device as stored, if it has a certificate.
pub(crate) fn certified_device(
    device_id: DeviceId,
    key: Vec<u8>,
    certificate: Vec<u8>,
) -> Result<Option<Device>, StorageError> {
    if certificate.is_empty() {
        return Ok(None);
    }
    Ok(Some(Device {
        device_id,
        device_key: DeviceKey::from_bytes(fixed(key)?),
        certificate: Certificate::from_bytes(fixed(certificate)?),
    }))
}

/// What a key bundle put does, decided against the stored bundle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BundlePut {
    /// The bundle is the first or extends the stored one; storing it adds this
    /// many bytes to the account's usage.
    Store { added_bytes: u64 },
    /// The stored bundle is the same as or extends the one put.
    Keep,
}

/// The bytes a stored key bundle counts against its account: everything kept
/// but the account key, which the account already holds.
pub(crate) fn bundle_bytes(bundle: &KeyBundle) -> u64 {
    let keys: usize = bundle
        .keys
        .as_slice()
        .iter()
        .map(|key| 1 + key.kem_public.as_bytes().len())
        .sum();
    // Person ID, device ID, device key, certificate and signature.
    (keys + 16 + 16 + 32 + 64 + 64) as u64
}

/// Applies the put rules of "Key bundles" in docs/sync-wire-protocol.md.
pub(crate) fn plan_bundle_put(
    stored: Option<&KeyBundle>,
    bundle: &KeyBundle,
) -> Result<BundlePut, StorageError> {
    match stored {
        None => Ok(BundlePut::Store {
            added_bytes: bundle_bytes(bundle),
        }),
        Some(stored) if stored.extends(bundle) => Ok(BundlePut::Keep),
        Some(stored) if bundle.extends(stored) => Ok(BundlePut::Store {
            added_bytes: bundle_bytes(bundle).saturating_sub(bundle_bytes(stored)),
        }),
        Some(_) => Err(StorageError::IdentityConflict),
    }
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

pub(crate) fn action_name(action: tracker_proto::Action) -> &'static str {
    match action {
        tracker_proto::Action::Create => "create",
        tracker_proto::Action::Join => "join",
        tracker_proto::Action::Session => "session",
    }
}

pub(crate) fn action_from(name: &str) -> Result<tracker_proto::Action, StorageError> {
    match name {
        "create" => Ok(tracker_proto::Action::Create),
        "join" => Ok(tracker_proto::Action::Join),
        "session" => Ok(tracker_proto::Action::Session),
        other => Err(StorageError::Backend(format!(
            "unknown challenge action {other}"
        ))),
    }
}

/// Unix seconds as stored; times after the year 2262 are clamped.
pub(crate) fn time_to_db(seconds: u64) -> i64 {
    i64::try_from(seconds).unwrap_or(i64::MAX)
}

pub(crate) fn kind_from(name: &str) -> Result<StreamKind, StorageError> {
    match name {
        "keyring" => Ok(StreamKind::Keyring),
        "project" => Ok(StreamKind::Project),
        other => Err(StorageError::Backend(format!(
            "unknown stream kind {other}"
        ))),
    }
}

/// Who pays for an append, and the limits it is checked against in its
/// transaction (docs/sync-wire-protocol.md, "Shared project streams").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Charge {
    /// The account whose new ops per hour the entries count against: the
    /// bearer who pushes. The stream's owner pays for the stored bytes.
    pub pusher: SyncAccountId,
    /// The limits of each account, for the owner's bytes and the pusher's ops.
    pub quota: Quota,
    /// For a shared project, the most ciphertext bytes its stream may hold,
    /// so that its members cannot use up the owner's quota.
    pub max_stream_bytes: Option<u64>,
    /// For a shared project, the roster head that the push was checked
    /// against. If the roster has changed since, nothing new is stored
    /// (`HeadChanged`) and the caller checks the push again, so that no
    /// envelope of an epoch that a removal closed slips in after its cut.
    pub roster_head: Option<Sequence>,
    /// The head of the device list of the stream's owner that the push was
    /// checked against, 0 if it had none. If the list has changed since,
    /// nothing new is stored (`DeviceListChanged`) and the caller checks the
    /// push again, so that no envelope of a device slips in after its
    /// removal without its device manifest listing it.
    pub device_list_head: Option<Sequence>,
}

/// How an entry that ends what a manifest covers is checked against the
/// envelopes the relay holds: a device list entry that removes a device
/// (docs/sync-wire-protocol.md, "Device list checks"), and a roster's cut or
/// device cut ("Roster checks for removal", "Roster checks for device
/// removal"). Entries of other types ignore it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemovalCheck {
    /// The manifest must list every envelope that the entry covers.
    EveryEnvelope,
    /// Repair returns the entry (`returned`): only the manifest's count and
    /// hash are checked, since the removed member or device may have pushed
    /// to a restored relay.
    Returned,
}

/// Per-account limits, enforced in the append transaction so that every server
/// instance sees the same totals. Only new entries are charged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quota {
    /// Ciphertext bytes the account may store in total.
    pub max_bytes: u64,
    /// New ops the account may append in one hour.
    pub max_ops_per_hour: u64,
}

impl Quota {
    pub const UNLIMITED: Self = Self {
        max_bytes: u64::MAX,
        max_ops_per_hour: u64::MAX,
    };
}

/// An account's usage as stored: total bytes, and the current one-hour
/// window's start time and op count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Usage {
    pub bytes: u64,
    pub window_start: u64,
    pub window_ops: u64,
}

/// The ciphertext bytes that an append adds.
pub(crate) fn new_bytes(plan: &AppendPlan) -> u64 {
    plan.new
        .iter()
        .map(|&index| plan.entries[index].envelope.ciphertext.as_bytes().len() as u64)
        .sum()
}

/// Reads a stored count, which is never negative.
pub(crate) fn count_from_db(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

/// Adds an append to `usage`, or refuses it if it would pass `quota`.
pub(crate) fn charge(
    usage: Usage,
    new_bytes: u64,
    new_ops: u64,
    quota: Quota,
    now: u64,
) -> Result<Usage, StorageError> {
    let (window_start, window_ops) = if now >= usage.window_start.saturating_add(3600) {
        (now, 0)
    } else {
        (usage.window_start, usage.window_ops)
    };
    let bytes = usage.bytes.saturating_add(new_bytes);
    let window_ops = window_ops.saturating_add(new_ops);
    if bytes > quota.max_bytes || window_ops > quota.max_ops_per_hour {
        return Err(StorageError::QuotaExceeded);
    }
    Ok(Usage {
        bytes,
        window_start,
        window_ops,
    })
}

/// Adds new ops to `usage`'s hourly count only, or refuses them if they would
/// pass `quota`: for a pusher whose bytes another account pays for.
pub(crate) fn charge_ops(
    usage: Usage,
    new_ops: u64,
    quota: Quota,
    now: u64,
) -> Result<Usage, StorageError> {
    let charged = charge(Usage { bytes: 0, ..usage }, 0, new_ops, quota, now)?;
    Ok(Usage {
        bytes: usage.bytes,
        ..charged
    })
}

/// Charges an append: bytes to the stream's owner and ops to the pusher, who
/// may be the same account. Returns both usages to store, the owner's first;
/// the pusher's is `None` when it is the owner.
pub(crate) fn charge_append(
    owner: Usage,
    pusher: Option<Usage>,
    new_bytes: u64,
    new_ops: u64,
    quota: Quota,
    now: u64,
) -> Result<(Usage, Option<Usage>), StorageError> {
    match pusher {
        None => Ok((charge(owner, new_bytes, new_ops, quota, now)?, None)),
        Some(pusher) => {
            let bytes = charge_bytes(owner.bytes, new_bytes, quota)?;
            let pusher = charge_ops(pusher, new_ops, quota, now)?;
            Ok((Usage { bytes, ..owner }, Some(pusher)))
        }
    }
}

/// Refuses an append that would take a shared project's stream past its limit.
pub(crate) fn check_stream_bytes(
    stored: u64,
    new_bytes: u64,
    limit: Option<u64>,
) -> Result<(), StorageError> {
    match limit {
        Some(limit) if new_bytes > 0 && stored.saturating_add(new_bytes) > limit => {
            Err(StorageError::QuotaExceeded)
        }
        _ => Ok(()),
    }
}

/// A key bundle from its stored columns: account key, person ID, encoded keys,
/// device ID, device key, certificate and signature.
pub(crate) fn stored_bundle(
    account: SyncAccountId,
    columns: Vec<Vec<u8>>,
) -> Result<KeyBundle, StorageError> {
    let [
        account_key,
        person,
        keys,
        device_id,
        device_key,
        certificate,
        sig,
    ]: [Vec<u8>; 7] = columns
        .try_into()
        .map_err(|_| backend("stored key bundle has the wrong columns"))?;
    Ok(KeyBundle {
        account_id: account,
        account_key: AccountKey::from_bytes(fixed(account_key)?),
        person_id: PersonId::from_bytes(fixed(person)?),
        keys: BundleKeys::decode(&keys).map_err(backend)?,
        device: Device {
            device_id: DeviceId::from_bytes(fixed(device_id)?),
            device_key: DeviceKey::from_bytes(fixed(device_key)?),
            certificate: Certificate::from_bytes(fixed(certificate)?),
        },
        sig: BundleSignature::from_bytes(fixed(sig)?),
    })
}

/// Adds stored bytes that are not ops, such as a key bundle, or refuses them if
/// they would pass `quota`. The op rate is not charged.
pub(crate) fn charge_bytes(stored: u64, added: u64, quota: Quota) -> Result<u64, StorageError> {
    let bytes = stored.saturating_add(added);
    if added > 0 && bytes > quota.max_bytes {
        return Err(StorageError::QuotaExceeded);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::{Quota, StorageError, Usage, charge};

    const QUOTA: Quota = Quota {
        max_bytes: 100,
        max_ops_per_hour: 3,
    };

    fn usage(bytes: u64, window_start: u64, window_ops: u64) -> Usage {
        Usage {
            bytes,
            window_start,
            window_ops,
        }
    }

    #[test]
    fn an_append_within_the_quota_is_charged() {
        assert_eq!(
            charge(usage(10, 1000, 1), 50, 2, QUOTA, 1500),
            Ok(usage(60, 1000, 3))
        );
    }

    #[test]
    fn stored_bytes_never_reset() {
        assert_eq!(
            charge(usage(90, 0, 0), 11, 1, QUOTA, 999_999),
            Err(StorageError::QuotaExceeded)
        );
        assert_eq!(
            charge(usage(90, 0, 0), 10, 1, QUOTA, 999_999),
            Ok(usage(100, 999_999, 1))
        );
    }

    #[test]
    fn the_op_rate_resets_after_an_hour() {
        assert_eq!(
            charge(usage(0, 1000, 3), 1, 1, QUOTA, 4599),
            Err(StorageError::QuotaExceeded)
        );
        assert_eq!(
            charge(usage(0, 1000, 3), 1, 1, QUOTA, 4600),
            Ok(usage(1, 4600, 1))
        );
    }
}
