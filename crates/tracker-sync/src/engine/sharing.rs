//! The account encryption key and key bundles (docs/sync-encryption.md,
//! "Account encryption key and key bundle"; docs/sync-wire-protocol.md,
//! "Key bundles"): the type `03` seed in the keyring, publishing this
//! account's bundle, and fetching and verifying another account's.

use std::collections::BTreeMap;

use serde::Deserialize;
use thiserror::Error;
use tracker_core::AccountId;
use tracker_crypto::{
    KemAlgorithm, KemError, KemPublicKey, KemSeed, KeyringRecord, SecureRandom, SharingRecord,
    random_bytes, verify_signature,
};
use tracker_proto::{
    AccountKey, BundleKey, BundleKeys, BundleSignature, Certificate, Device, DeviceId, DeviceKey,
    ErrorCode, Info, InvalidKeyBundle, KemAlg, KeyBundle, PersonId, ShareCode, SyncAccountId,
    WireOpId, device_certificate_frame,
};
use tracker_store::{DeviceRecord, KeyBundleRecord, KeyringEntry};

use super::{KEYRING_ATTEMPTS, SyncEngine, open_keyring_entry};
use crate::{SyncError, Transport};

/// Why a sharing operation failed. Relay and store failures are in `Sync`.
#[derive(Debug, Error)]
pub enum SharingError {
    /// `Info.sharing` is absent or false. No sharing request was sent.
    #[error("the relay does not support sharing; it must be upgraded before sharing can be used")]
    RelayWithoutSharing,
    /// The keyring has no person ID yet, which the key bundle names.
    #[error("this account has no person ID in its keyring yet; run tracker sync first")]
    NoIdentity,
    #[error("that share code is this account's own")]
    OwnShareCode,
    /// The relay holds no key bundle for the account.
    #[error("the account of that share code has not published its key bundle on this relay")]
    NoKeyBundle,
    /// The bundle failed one of the checks that chain it to the share code.
    #[error("the relay returned a key bundle that is not authentic: {0}")]
    InvalidBundle(#[from] BundleError),
    /// A bundle that does not extend the one this device verified for the
    /// account. The stored bundle is kept.
    #[error(
        "the relay returned a key bundle that drops or changes a key of the one this device already verified for that account; the relay is at fault"
    )]
    BundleNotExtended,
    /// The relay holds a bundle for this account that does not extend the one
    /// this device publishes: two devices of the account disagree about a key.
    #[error(
        "two devices of this account disagree about its encryption key, so sharing commands stop; report this"
    )]
    KeyConflict,
    /// The key that would be sealed to fails the checks of its algorithm.
    #[error("the key bundle's encryption key cannot be used: {0}")]
    InvalidEncryptionKey(KemError),
    /// The relay gave a device of that account another key than the one this
    /// device stored for the same device ID.
    #[error("the relay returned another key for a device that this device already verified")]
    DeviceConflict,
    /// Sharing needs the display name that the invitation and the owner's
    /// `member.set` carry.
    #[error("no display name is set; set one before sharing")]
    NoDisplayName,
    #[error("the display name is not valid: {0}")]
    InvalidDisplayName(String),
    #[error("no such project")]
    ProjectNotFound,
    /// Leaving and rejoining are for projects shared with this account.
    #[error("this account owns that project; only a member can leave or rejoin it")]
    OwnProject,
    #[error("no such invitation; sync first")]
    InvitationNotFound,
    #[error("that invitation was accepted already")]
    InvitationAccepted,
    /// Another account owns it; only its owner can invite.
    #[error("the project is shared with this account by its owner; only the owner can invite")]
    NotOwnProject,
    /// The invitee's person ID is the actor of an op in the project, so the
    /// invitee could claim that history (docs/sync-encryption.md, "Roster").
    #[error(
        "that person's ID is already the actor of changes in this project, so they cannot be invited"
    )]
    PersonIsActor,
    /// The roster lists the invitee's person ID under another account, or it
    /// is the owner's.
    #[error("the roster already lists that person under another account")]
    PersonOnRoster,
    /// The relay is at fault with the project's roster.
    #[error(
        "the relay does not enforce the removal of members; it must be upgraded before anyone can be removed"
    )]
    RelayWithoutRemoval,
    #[error("the project is shared with this account by its owner; only the owner can remove")]
    RemoveNotOwner,
    #[error("the owner cannot be removed from their own project")]
    RemoveOwner,
    #[error("that account is not a current member of the project")]
    NotAMember,
    /// The roster shows the account removed: before the call, or by the
    /// call's own sync, which finished a removal begun on another device.
    #[error("that account was already removed from the project")]
    AlreadyRemoved,
    #[error(
        "a removal from this project is not finished on this device; sync to finish it before removing anyone else"
    )]
    RemovalInProgress,
    #[error("another device of the owner changed the roster first; the removal was not made")]
    RemovalSuperseded,
    /// The keyring's first type `08` record for the next epoch names another
    /// account: its removal was begun, the epoch's key may have reached
    /// every other member, and it must be finished first. `name` is the
    /// person's name in the project, if it says one.
    #[error(
        "the removal of {} from this project was begun and is not finished; sync to finish it before removing anyone else",
        name.as_deref().unwrap_or("another member")
    )]
    RemovalBegun {
        account: tracker_core::SyncAccountId,
        name: Option<String>,
    },
    #[error(
        "the project holds {count} changes since the last removal, more than the {limit} the relay accepts in one cut"
    )]
    ManifestTooLarge { count: u64, limit: u64 },
    #[error(
        "a removed device signed {count} changes in the project, more than the {limit} the relay accepts in one device cut"
    )]
    DeviceCutTooLarge { count: u64, limit: u64 },
    /// The relay kept answering that the roster or the project's stream
    /// changed while a device cut was built: a stream served late keeps
    /// lacking an envelope that the relay holds.
    #[error(
        "the project's stream kept changing while a removed device's cut was built, and the relay kept asking for its manifest to be built again"
    )]
    DeviceCutRaced,
    #[error(transparent)]
    Roster(#[from] crate::RosterFault),
    #[error("the invitation cannot be sealed: {0}")]
    Invitation(tracker_crypto::InvitationError),
    /// A local op could not be built.
    #[error(transparent)]
    Op(tracker_core::Error),
    #[error(transparent)]
    Sync(#[from] SyncError),
}

impl From<tracker_store::Error> for SharingError {
    fn from(error: tracker_store::Error) -> Self {
        Self::Sync(SyncError::Store(error))
    }
}

/// The checks that accept a key bundle for an expected account, in the order
/// the encryption specification gives them; verification stops at the first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum BundleError {
    /// The bundle names another account than the expected one.
    #[error("it belongs to another account")]
    OtherAccount,
    /// 1: `SHA256(account_key)` is not the expected account ID.
    #[error("its account key does not match the account ID")]
    AccountKey,
    /// 2: the device certificate does not verify under the account key.
    #[error("its device certificate does not verify under the account key")]
    Certificate,
    /// 3: the bundle signature does not verify under the certified device key.
    #[error("its signature does not verify under the device key")]
    Signature,
    /// 4: the key list does not have the required form.
    #[error("its key list is not valid: {0}")]
    KeyList(InvalidKeyBundle),
    /// 5: no key has an `alg` that this version supports.
    #[error("it has no key of an algorithm that this version supports; an upgrade may be needed")]
    NoSupportedKey,
}

/// What publishing this account's key bundle did.
#[derive(Debug, Clone)]
pub struct PublishedBundle {
    /// The bundle this device built and signed.
    pub sent: KeyBundle,
    /// The bundle the relay holds: the same keys as `sent`, or more.
    pub held: KeyBundle,
    /// This account's share code, for others to fetch the bundle by.
    pub share_code: ShareCode,
    /// The `alg` of each type `03` record that this version does not support.
    /// Each is kept and skipped; an upgrade may be needed.
    pub unsupported_seed_algs: Vec<u8>,
}

/// Another account's key bundle, verified against its share code and stored.
#[derive(Debug, Clone)]
pub struct VerifiedBundle {
    pub bundle: KeyBundle,
    /// The key with the highest `alg` that this version supports, checked
    /// for its algorithm: the one to seal an invitation to.
    pub encryption_key: KemPublicKey,
    /// Keys of an `alg` that this version does not support: stored, never
    /// used.
    pub unsupported_algs: Vec<KemAlg>,
}

/// A key bundle as the relay sent it, before the checks. Its key list is not
/// yet checked for form, so that the checks run in their order.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RelayedBundle {
    account_id: SyncAccountId,
    account_key: AccountKey,
    person_id: PersonId,
    keys: Vec<RelayedKey>,
    device: RelayedDevice,
    sig: BundleSignature,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RelayedKey {
    alg: u8,
    kem_public: tracker_proto::KemPublicKey,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RelayedDevice {
    device_id: DeviceId,
    device_key: DeviceKey,
    certificate: Certificate,
}

impl RelayedBundle {
    /// The signed frame over the keys as sent, or `None` if no frame can hold
    /// them, so that no signature can cover them.
    fn signature_frame(&self) -> Option<Vec<u8>> {
        let mut frame = b"tracker/v1/key-bundle".to_vec();
        frame.extend(self.account_id.as_bytes());
        frame.extend(self.person_id.as_bytes());
        frame.push(u8::try_from(self.keys.len()).ok()?);
        for key in &self.keys {
            let public = key.kem_public.as_bytes();
            frame.push(key.alg);
            frame.extend(u16::try_from(public.len()).ok()?.to_be_bytes());
            frame.extend(public);
        }
        frame.extend(self.device.device_id.as_bytes());
        Some(frame)
    }

    /// The checks of "Account encryption key and key bundle", in order.
    fn verify(self, expected: SyncAccountId) -> Result<KeyBundle, BundleError> {
        if self.account_id != expected {
            return Err(BundleError::OtherAccount);
        }
        if self.account_key.sync_account_id() != expected {
            return Err(BundleError::AccountKey);
        }
        let certificate = device_certificate_frame(
            self.account_id,
            self.device.device_id,
            self.device.device_key,
        );
        verify_signature(
            self.account_key.as_bytes(),
            &certificate,
            self.device.certificate.as_bytes(),
        )
        .map_err(|_| BundleError::Certificate)?;
        let frame = self.signature_frame().ok_or(BundleError::Signature)?;
        verify_signature(
            self.device.device_key.as_bytes(),
            &frame,
            self.sig.as_bytes(),
        )
        .map_err(|_| BundleError::Signature)?;
        let keys = self
            .keys
            .into_iter()
            .map(|key| {
                Ok(BundleKey {
                    alg: KemAlg::new(key.alg).ok_or(InvalidKeyBundle::Alg)?,
                    kem_public: key.kem_public,
                })
            })
            .collect::<Result<Vec<_>, InvalidKeyBundle>>()
            .and_then(BundleKeys::new)
            .map_err(BundleError::KeyList)?;
        if !keys
            .as_slice()
            .iter()
            .any(|key| KemAlgorithm::from_tag(key.alg.get()).is_ok())
        {
            return Err(BundleError::NoSupportedKey);
        }
        Ok(KeyBundle {
            account_id: self.account_id,
            account_key: self.account_key,
            person_id: self.person_id,
            keys,
            device: Device {
                device_id: self.device.device_id,
                device_key: self.device.device_key,
                certificate: self.device.certificate,
            },
            sig: self.sig,
        })
    }
}

impl<T: Transport + ?Sized> SyncEngine<'_, T> {
    /// Fails unless the relay reports that it serves the sharing routes. Call
    /// it before any sharing request.
    pub(super) fn require_sharing(&self) -> Result<(), SharingError> {
        let info: Info = self.relay.get("/v1/info", None)?;
        if info.sharing {
            Ok(())
        } else {
            Err(SharingError::RelayWithoutSharing)
        }
    }

    /// Makes the keyring hold the account's encryption key seed for `alg`
    /// `01`. The first sharing operation of the account generates it and
    /// appends it as type `03` with the keyring's append condition. A device
    /// that loses the race drops its own seed and adopts the confirmed one.
    /// The seed lives only in the encrypted keyring.
    pub fn ensure_encryption_key(
        &mut self,
        random: &mut impl SecureRandom,
    ) -> Result<(), SharingError> {
        self.require_sharing()?;
        self.ensure_seed(random)
    }

    fn ensure_seed(&mut self, random: &mut impl SecureRandom) -> Result<(), SharingError> {
        self.pull_keyring()?;
        if self.keyring.identity().is_none() {
            return Err(SharingError::NoIdentity);
        }
        for _ in 0..KEYRING_ATTEMPTS {
            self.drop_settled_proposals()?;
            if self.keyring.encryption_seed(KemAlgorithm::XWing).is_some() {
                return Ok(());
            }
            self.propose_encryption_seed(random)?;
            let proposals: Vec<KeyringEntry> = self
                .store
                .keyring_entries()?
                .into_iter()
                .filter(|entry| entry.seq.is_none())
                .collect();
            self.append_proposals(&proposals)?;
        }
        self.drop_settled_proposals()?;
        if self.keyring.encryption_seed(KemAlgorithm::XWing).is_some() {
            Ok(())
        } else {
            Err(SyncError::Busy.into())
        }
    }

    /// Proposes a new type `03` seed for `alg` `01`, unless one is waiting,
    /// as after an interrupted operation.
    fn propose_encryption_seed(&mut self, random: &mut impl SecureRandom) -> Result<(), SyncError> {
        for entry in self.store.keyring_entries()? {
            if entry.seq.is_some() {
                continue;
            }
            if let KeyringRecord::Unknown { record_type, body } =
                open_keyring_entry(&self.secrets, self.account_id, &entry)?
                && let Ok(Some(SharingRecord::EncryptionSeed(seed))) =
                    SharingRecord::decode(record_type, &body)
                && seed.alg() == KemAlgorithm::XWing
            {
                return Ok(());
            }
        }
        let seed = KemSeed::generate(KemAlgorithm::XWing, random)?;
        let record = KeyringRecord::decode(&SharingRecord::EncryptionSeed(seed).encode())
            .map_err(|error| SyncError::Keyring(error.to_string()))?;
        let record_id = WireOpId::from_bytes(random_bytes(random)?);
        let envelope = self.seal_keyring_record(&record, record_id, random)?;
        let json = serde_json::to_string(&envelope)
            .map_err(|error| SyncError::Keyring(error.to_string()))?;
        self.store
            .propose_keyring_entry(record_id.as_bytes(), &json)?;
        Ok(())
    }

    /// Publishes this account's key bundle, creating the encryption key
    /// first if the account has none. The bundle holds a key for every type
    /// `03` seed of a supported `alg`, with the person ID of the type `02`
    /// record, signed by this device. Publishing again is harmless, so
    /// repair calls this too.
    ///
    /// The relay answers with the bundle it then holds, which must be the
    /// same as or extend the one sent. If it holds one that does not, this
    /// fetches and verifies it, and reports `KeyConflict` unless it extends
    /// the one sent.
    pub fn publish_key_bundle(
        &mut self,
        random: &mut impl SecureRandom,
    ) -> Result<PublishedBundle, SharingError> {
        self.require_sharing()?;
        self.ensure_seed(random)?;
        let (person, _) = self.keyring.identity().ok_or(SharingError::NoIdentity)?;
        let keys = self
            .keyring
            .encryption_seeds()
            .map(|seed| {
                let public = seed.public_key();
                Ok(BundleKey {
                    alg: KemAlg::new(seed.alg().tag()).ok_or(InvalidKeyBundle::Alg)?,
                    kem_public: tracker_proto::KemPublicKey::try_from(public.as_bytes().to_vec())
                        .map_err(|_| InvalidKeyBundle::KeyLength)?,
                })
            })
            .collect::<Result<Vec<_>, InvalidKeyBundle>>()
            .and_then(BundleKeys::new)
            .map_err(|error| SyncError::Keyring(format!("cannot build the key bundle: {error}")))?;
        let mut sent = KeyBundle {
            account_id: self.account_id,
            account_key: AccountKey::from_bytes(self.enrollment.account_key),
            person_id: PersonId::from_bytes(person),
            keys,
            device: Device {
                device_id: self.device_id,
                device_key: DeviceKey::from_bytes(self.enrollment.device_key),
                certificate: Certificate::from_bytes(self.enrollment.certificate),
            },
            sig: BundleSignature::from_bytes([0; 64]),
        };
        sent.sig = BundleSignature::from_bytes(self.secrets.device.sign(&sent.signature_frame()));
        let held = match self.authorized(|token| {
            self.relay
                .put::<_, RelayedBundle>("/v1/keys", &sent, Some(token))
        }) {
            Ok(held) => self.accept_held(held, &sent)?,
            Err(SyncError::Rejected {
                code: ErrorCode::IdentityConflict,
                ..
            }) => {
                let stored = self.get_bundle(self.account_id)?;
                if !stored.extends(&sent) {
                    return Err(SharingError::KeyConflict);
                }
                stored
            }
            Err(error) => return Err(error.into()),
        };
        Ok(PublishedBundle {
            sent,
            held,
            share_code: ShareCode::from(self.account_id),
            unsupported_seed_algs: self.keyring.unsupported_seed_algs(),
        })
    }

    /// Accepts the relay's answer to a publication if it is the bundle sent
    /// or one that extends it. Another device's bundle is verified first.
    fn accept_held(
        &self,
        held: RelayedBundle,
        sent: &KeyBundle,
    ) -> Result<KeyBundle, SharingError> {
        let held = held.verify(self.account_id).map_err(|error| {
            SyncError::RelayFault(format!(
                "the relay holds a key bundle that is not authentic: {error}"
            ))
        })?;
        if held.extends(sent) {
            Ok(held)
        } else {
            Err(SyncError::RelayFault(
                "the relay answered a key bundle with one that does not extend it".to_owned(),
            )
            .into())
        }
    }

    /// Fetches and verifies an account's key bundle.
    pub(super) fn get_bundle(&self, account: SyncAccountId) -> Result<KeyBundle, SharingError> {
        let path = format!("/v1/accounts/{account}/keys");
        let relayed: RelayedBundle =
            match self.authorized(|token| self.relay.get(&path, Some(token))) {
                Ok(relayed) => relayed,
                Err(SyncError::Rejected {
                    code: ErrorCode::NotFound,
                    ..
                }) => return Err(SharingError::NoKeyBundle),
                Err(error) => return Err(error.into()),
            };
        Ok(relayed.verify(account)?)
    }

    /// Fetches the key bundle of the account a share code names, verifies it
    /// against the code, and stores it with its device. A bundle that does
    /// not extend the one stored for the account is a relay fault and
    /// replaces nothing. Returns the key to seal an invitation to: the one
    /// with the highest `alg` this version supports.
    pub fn fetch_key_bundle(&mut self, code: &ShareCode) -> Result<VerifiedBundle, SharingError> {
        let account = code.account();
        if account == self.account_id {
            return Err(SharingError::OwnShareCode);
        }
        self.require_sharing()?;
        let bundle = self.get_bundle(account)?;
        let record = KeyBundleRecord {
            account: tracker_core::SyncAccountId::from_bytes(*account.as_bytes()),
            account_key: *bundle.account_key.as_bytes(),
            person: AccountId::from_bytes(*bundle.person_id.as_bytes()),
            keys: bundle
                .keys
                .as_slice()
                .iter()
                .map(|key| (key.alg.get(), key.kem_public.as_bytes().to_vec()))
                .collect::<BTreeMap<_, _>>(),
        };
        if let Some(stored) = self.store.key_bundle(record.account)?
            && !extends(&record, &stored)
        {
            return Err(SharingError::BundleNotExtended);
        }
        let encryption_key = bundle
            .keys
            .as_slice()
            .iter()
            .rev()
            .find_map(|key| {
                let alg = KemAlgorithm::from_tag(key.alg.get()).ok()?;
                Some(KemPublicKey::new(alg, key.kem_public.as_bytes()))
            })
            .ok_or(BundleError::NoSupportedKey)?
            .map_err(SharingError::InvalidEncryptionKey)?;
        match self.store.store_key_bundle(&record) {
            Err(tracker_store::Error::KeyBundleNotExtended) => {
                return Err(SharingError::BundleNotExtended);
            }
            result => result?,
        }
        match self.store.store_device(&DeviceRecord {
            account: record.account,
            device: tracker_core::DeviceId::from_bytes(*bundle.device.device_id.as_bytes()),
            device_key: *bundle.device.device_key.as_bytes(),
            certificate: *bundle.device.certificate.as_bytes(),
        }) {
            Err(tracker_store::Error::DeviceConflict) => return Err(SharingError::DeviceConflict),
            result => result?,
        }
        let unsupported_algs = bundle
            .keys
            .as_slice()
            .iter()
            .map(|key| key.alg)
            .filter(|alg| KemAlgorithm::from_tag(alg.get()).is_err())
            .collect();
        Ok(VerifiedBundle {
            bundle,
            encryption_key,
            unsupported_algs,
        })
    }
}

/// Whether `bundle` holds every key of `stored` for the same account key and
/// person, as "extends" defines it.
fn extends(bundle: &KeyBundleRecord, stored: &KeyBundleRecord) -> bool {
    bundle.account_key == stored.account_key
        && bundle.person == stored.person
        && stored
            .keys
            .iter()
            .all(|(alg, key)| bundle.keys.get(alg) == Some(key))
}
