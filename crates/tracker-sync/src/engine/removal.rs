//! What every device does when a member is removed from a shared project
//! (docs/sync-encryption.md, "Removing a member"; docs/sync-wire-protocol.md,
//! "Removing a member"; ADR 0019): fetching and verifying the manifest of each
//! cut, checking again the envelopes applied before it, judging envelopes of a
//! closed epoch, applying key updates, and stopping a project that removed
//! this device's account. The owner's removal procedure is not here.

use std::collections::HashSet;

use serde::Deserialize;
use thiserror::Error;
use tracker_core::ProjectId;
use tracker_crypto::{
    KemSeed, KeyEpoch, KeyUpdateContent, KeyUpdateError, KeyUpdateHeader, ProjectKey,
    SealedKeyUpdate, SecureRandom, SharingRecord,
};
use tracker_proto::{
    CutPage, Envelope, EnvelopeDigest, ErrorCode, KeyUpdate, KeyUpdateId, RosterChain, from_json,
};
use tracker_store::KeyringEntry;

use super::{
    KEYRING_ATTEMPTS, PAGE, SyncEngine, parse_envelope,
    roster::{RosterError, RosterFault, RosterTarget},
};
use crate::{SharingReport, SyncError, Transport};

/// Digests asked for per page of a manifest.
const MANIFEST_PAGE: u32 = 4096;

/// Why a key update was not applied. It stays on the relay.
#[derive(Debug, Error)]
pub enum KeyUpdateFault {
    /// Step 1: its form or lengths.
    #[error("the key update is malformed: {0}")]
    Malformed(String),
    /// Step 1: this account holds no encryption key for its `alg`.
    #[error("the key update uses key algorithm {0}, for which this account has no encryption key")]
    UnsupportedAlgorithm(u8),
    /// Step 1: sealed to another encryption key than this account's.
    #[error("the key update is sealed to another encryption key than this account's")]
    WrongKemKey,
    /// Step 1.
    #[error("the key update is addressed to another account")]
    WrongRecipient,
    /// Step 3: the sender's device is not certified by the project's owner.
    #[error("the key update's signing device is not certified by the project's owner")]
    SenderDeviceNotCertified,
    /// Step 3.
    #[error("the key update's signature does not verify")]
    BadSignature,
    /// Step 6: it does not open with this account's key, or is malformed.
    #[error("the key update cannot be opened: {0}")]
    Unreadable(KeyUpdateError),
    /// An authentic key update that the owner's device got wrong: another
    /// epoch or project inside than outside, or another key for an epoch
    /// this account holds.
    #[error("the project's owner sent a wrong key update: {0}")]
    Sender(String),
}

/// What the recipient's checks decided for one key update.
enum Verdict {
    /// Append this key as type `05`, then delete the update.
    Apply {
        project: [u8; 16],
        content: KeyUpdateContent,
    },
    /// The keyring already holds this very key: delete the update.
    Delete,
    /// Not yet: its invitation, its removal record or an earlier epoch is
    /// missing. Nothing is reported.
    Wait,
    Fault(KeyUpdateFault),
}

/// A page of key updates whose items are parsed one by one, so that one
/// malformed item is reported and does not hide the others.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RelayedKeyUpdates {
    updates: Vec<serde_json::Value>,
    next_after: Option<KeyUpdateId>,
}

/// Whether a removal closed `epoch`: it is below the roster epoch and not
/// from before sharing, below the epoch of entry 1, which needs no cut.
pub(super) fn is_closed(chain: &RosterChain, epoch: u32) -> bool {
    chain
        .accounts()
        .first()
        .is_some_and(|owner| owner.epoch <= epoch && epoch < chain.epoch())
}

/// See [`SyncEngine::held_envelope`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Held {
    Push,
    Wait,
    Reseal,
}

impl<T: Transport + ?Sized> SyncEngine<'_, T> {
    /// Fetches and verifies the manifest of every cut of the roster that has
    /// none stored. A manifest the relay does not serve, as to a removed
    /// account or before the relay supports removal, stays missing, and the
    /// envelopes of its epoch wait. Before a verified manifest is stored,
    /// the envelopes applied earlier at its epoch are checked against it.
    pub(super) fn fetch_manifests(
        &mut self,
        target: &RosterTarget,
        chain: &RosterChain,
    ) -> Result<(), RosterError> {
        for cut in chain.cuts() {
            let owner = target.core_owner();
            if self
                .store
                .cut_manifest(owner, target.stream.as_bytes(), cut.epoch)?
                .is_some()
            {
                continue;
            }
            let Some(digests) = self.fetch_manifest(target, cut.epoch)? else {
                continue;
            };
            chain
                .verify_manifest(cut.epoch, &digests)
                .map_err(|error| {
                    RosterError::Fault(RosterFault::Manifest {
                        epoch: cut.epoch,
                        error,
                    })
                })?;
            // Checked before storing, so that an interrupted check runs
            // again with the next fetch; it is idempotent.
            self.check_applied_against_cut(target, cut.epoch, &digests)?;
            let digests: Vec<[u8; 32]> = digests.iter().map(|digest| *digest.as_bytes()).collect();
            self.store
                .store_cut_manifest(owner, target.stream.as_bytes(), cut.epoch, &digests)?;
        }
        Ok(())
    }

    /// The manifest of `epoch` as the relay pages it, or `None` if it serves
    /// none. Its form is checked here; its hash by the caller.
    fn fetch_manifest(
        &self,
        target: &RosterTarget,
        epoch: u32,
    ) -> Result<Option<Vec<EnvelopeDigest>>, RosterError> {
        let mut digests: Vec<EnvelopeDigest> = Vec::new();
        let mut count = None;
        let page_fault = || RosterError::Fault(RosterFault::ManifestPage { epoch });
        loop {
            let path = format!(
                "/v1/accounts/{}/streams/{}/cuts/{epoch}?after={}&limit={MANIFEST_PAGE}",
                target.owner,
                target.stream,
                digests.len()
            );
            let page: CutPage = match self.authorized(|token| self.relay.get(&path, Some(token))) {
                Ok(page) => page,
                Err(SyncError::Rejected {
                    code: ErrorCode::NotFound,
                    ..
                }) if digests.is_empty() => return Ok(None),
                Err(error) => return Err(error.into()),
            };
            if page.epoch != epoch || count.is_some_and(|count| count != page.count) {
                return Err(page_fault());
            }
            count = Some(page.count);
            digests.extend(page.digests);
            if digests.len() as u64 > page.count {
                return Err(page_fault());
            }
            match page.next_after {
                None => return Ok(Some(digests)),
                Some(next) if next == digests.len() as u64 && next < page.count => {}
                Some(_) => return Err(page_fault()),
            }
        }
    }

    /// Checks again every envelope of `epoch` kept for the stream, which
    /// this device applied before it verified the cut. One whose digest the
    /// manifest lacks becomes a rejected record, and the view is rebuilt.
    /// This account's own unsent ops are left out: they are sealed again at
    /// the roster epoch, not rejected.
    fn check_applied_against_cut(
        &mut self,
        target: &RosterTarget,
        epoch: u32,
        digests: &[EnvelopeDigest],
    ) -> Result<(), SyncError> {
        let listed: HashSet<&EnvelopeDigest> = digests.iter().collect();
        let unsent: HashSet<tracker_core::OpId> = self
            .store
            .outbox()?
            .into_iter()
            .map(|entry| entry.op.id)
            .collect();
        let mut missing = Vec::new();
        for (op, json) in self
            .store
            .kept_envelopes_at_epoch(target.stream.as_bytes(), epoch)?
        {
            if unsent.contains(&op) {
                continue;
            }
            let envelope = parse_envelope(&json)?;
            if !listed.contains(&digest(&envelope, target)?) {
                missing.push(op);
            }
        }
        if !missing.is_empty() {
            self.cut_rejected += self.store.reject_cut_envelopes(
                target.stream.as_bytes(),
                &missing,
                &not_listed(epoch),
            )?;
        }
        Ok(())
    }

    /// Whether the verified manifest of a closed epoch lists the envelope;
    /// `None` while this device has no verified cut for it.
    pub(super) fn manifest_lists(
        &self,
        target: &RosterTarget,
        envelope: &Envelope,
    ) -> Result<Option<bool>, SyncError> {
        Ok(self.store.manifest_lists(
            target.core_owner(),
            target.stream.as_bytes(),
            envelope.key_epoch,
            digest(envelope, target)?.as_bytes(),
        )?)
    }

    /// What this device does with an envelope it holds for a shared
    /// project's op. One of a closed epoch is pushed only if the epoch's
    /// verified manifest lists it, and before the cut nothing of a closed
    /// epoch is pushed. One the manifest lacks is sealed again at the roster
    /// epoch, under the same wire op ID, if this device sealed it and the
    /// relay never accepted it; any other stays here.
    pub(super) fn held_envelope(
        &self,
        project: &[u8; 16],
        envelope: &Envelope,
        accepted: bool,
    ) -> Result<Held, SyncError> {
        let Some(target) = self.roster_target(project) else {
            return Ok(Held::Push);
        };
        if !is_closed(&self.stored_chain(&target)?, envelope.key_epoch) {
            return Ok(Held::Push);
        }
        Ok(match self.manifest_lists(&target, envelope)? {
            Some(true) => Held::Push,
            Some(false) if !accepted && envelope.device == self.device_id => Held::Reseal,
            _ => Held::Wait,
        })
    }

    /// The epoch and key to seal a new op of a project at: in a shared
    /// project with a verified roster, the roster epoch, once the keyring
    /// holds its key (until then the op waits); elsewhere the latest epoch.
    pub(super) fn seal_key(
        &self,
        project: &[u8; 16],
    ) -> Result<Option<(KeyEpoch, &ProjectKey)>, SyncError> {
        if let Some(target) = self.roster_target(project) {
            let chain = self.stored_chain(&target)?;
            if chain.head().get() > 0 {
                let Some(epoch) = KeyEpoch::new(chain.epoch()) else {
                    return Ok(None);
                };
                return Ok(self.keyring.key(project, epoch).map(|key| (epoch, key)));
            }
        }
        Ok(self.mapped(project).map(|(_, epoch, key)| (epoch, key)))
    }

    /// Whether the verified roster of a project shared with this account
    /// removed it and has not added it again. Such a project stops syncing
    /// on this device: nothing is pushed or pulled, and its data stays.
    pub(super) fn is_removed(&self, project: &[u8; 16]) -> Result<bool, SyncError> {
        let Some(target) = self.roster_target(project) else {
            return Ok(false);
        };
        if target.owner == self.account_id {
            return Ok(false);
        }
        let chain = self.stored_chain(&target)?;
        Ok(chain.account(&self.account_id).is_some() && !chain.is_current_member(&self.account_id))
    }

    /// Reads this account's key updates and applies each that passes the
    /// recipient's checks, in epoch order, as keyring type `05` with the
    /// keyring's condition; the update is deleted once the record is
    /// confirmed, and one whose key the keyring already holds is deleted
    /// too. One that waits stays silently; one that fails stays and is
    /// reported. A relay that does not serve key updates has none.
    pub(super) fn apply_key_updates(
        &mut self,
        report: &mut SharingReport,
        random: &mut impl SecureRandom,
    ) -> Result<(), SyncError> {
        let mut updates = Vec::new();
        let mut after: Option<KeyUpdateId> = None;
        loop {
            let path = match after {
                Some(after) => format!("/v1/key-updates?after={after}&limit={PAGE}"),
                None => format!("/v1/key-updates?limit={PAGE}"),
            };
            let page: RelayedKeyUpdates =
                match self.authorized(|token| self.relay.get(&path, Some(token))) {
                    Ok(page) => page,
                    Err(SyncError::Rejected {
                        code: ErrorCode::NotFound,
                        ..
                    }) => break,
                    Err(SyncError::InvalidResponse(reason)) => {
                        report
                            .key_update_faults
                            .push((None, KeyUpdateFault::Malformed(reason)));
                        break;
                    }
                    Err(error) => return Err(error),
                };
            for item in page.updates {
                match from_json::<KeyUpdate>(item.to_string().as_bytes()) {
                    Ok(update) => updates.push(update),
                    Err(error) => report
                        .key_update_faults
                        .push((None, KeyUpdateFault::Malformed(error.to_string()))),
                }
            }
            match page.next_after {
                Some(next) if after != Some(next) => after = Some(next),
                _ => break,
            }
        }
        // Several removals while this device was away arrive together; each
        // epoch needs the one before it.
        updates.sort_by_key(|update| update.epoch);
        for update in updates {
            match self.check_key_update(&update)? {
                Verdict::Apply { project, content } => {
                    self.append_later_key(project, content.epoch, &content.content_key, random)?;
                    self.delete_key_update(&update.id)?;
                    report.key_updates_applied += 1;
                }
                Verdict::Delete => self.delete_key_update(&update.id)?,
                Verdict::Wait => {}
                Verdict::Fault(fault) => {
                    report
                        .key_update_faults
                        .push((Some(*update.id.as_bytes()), fault));
                }
            }
        }
        self.replace_shared_projects()?;
        Ok(())
    }

    /// The recipient's checks of "Key updates", in their order.
    fn check_key_update(&mut self, update: &KeyUpdate) -> Result<Verdict, SyncError> {
        let fault = |fault| Ok(Verdict::Fault(fault));
        // 1. Lengths, an `alg` this account has a seed for, its key, the
        // recipient.
        if let Err(error) = update.header() {
            return fault(KeyUpdateFault::Malformed(error.to_string()));
        }
        let Some(epoch) = KeyEpoch::new(update.epoch) else {
            return fault(KeyUpdateFault::Malformed("its epoch is 0".to_owned()));
        };
        let header = KeyUpdateHeader {
            sender_account: *update.from.as_bytes(),
            recipient_account: *update.to.as_bytes(),
            project_stream: *update.stream.as_bytes(),
            update_id: *update.id.as_bytes(),
            alg: update.alg.get(),
            kem_key: *update.kem_key.as_bytes(),
            device: *update.device.as_bytes(),
            epoch,
        };
        let sealed = match SealedKeyUpdate::new(
            header,
            update.kem_ct.as_bytes().to_vec(),
            update.ciphertext.as_bytes().to_vec(),
        ) {
            Ok(sealed) => sealed,
            Err(KeyUpdateError::UnknownAlgorithm(alg)) => {
                return fault(KeyUpdateFault::UnsupportedAlgorithm(alg));
            }
            Err(error) => return fault(KeyUpdateFault::Malformed(error.to_string())),
        };
        let Some(seed) = self.keyring.encryption_seed(sealed.alg()) else {
            return fault(KeyUpdateFault::UnsupportedAlgorithm(update.alg.get()));
        };
        let seed = KemSeed::from_bytes(seed.alg(), seed.expose())
            .map_err(|_| SyncError::Keyring("an encryption seed is invalid".to_owned()))?;
        if seed.public_key().hash() != *update.kem_key.as_bytes() {
            return fault(KeyUpdateFault::WrongKemKey);
        }
        if update.to != self.account_id {
            return fault(KeyUpdateFault::WrongRecipient);
        }
        // 2. A type `04` record for the stream whose owner is the sender;
        // with none, the invitation may not be accepted yet.
        let Some((project, owner_key)) = self
            .keyring
            .joined()
            .find(|(_, joined)| {
                joined.stream == *update.stream.as_bytes()
                    && joined.owner == *update.from.as_bytes()
            })
            .map(|(project, joined)| (*project, joined.owner_key))
        else {
            return Ok(Verdict::Wait);
        };
        // 3. The sender's device is certified by that owner's key, and it
        // signed this.
        let owner_key = tracker_proto::AccountKey::from_bytes(owner_key);
        let device_key = match self.roster_device_key(update.from, &owner_key, update.device) {
            Ok(Some(key)) => key,
            Ok(None) | Err(SyncError::RelayFault(_)) => {
                return fault(KeyUpdateFault::SenderDeviceNotCertified);
            }
            Err(error) => return Err(error),
        };
        if sealed
            .verify_signature(device_key.as_bytes(), update.sig.as_bytes())
            .is_err()
        {
            return fault(KeyUpdateFault::BadSignature);
        }
        // 4. The verified roster holds the removal that opened this epoch.
        let target = self
            .roster_target(&project)
            .ok_or_else(|| SyncError::Keyring("a joined project has no roster".to_owned()))?;
        let chain = self.stored_chain(&target)?;
        if !chain
            .removals()
            .iter()
            .any(|removal| removal.new_epoch == update.epoch)
        {
            return Ok(Verdict::Wait);
        }
        // 5. The next epoch after those the keyring holds; a later one waits
        // for the earlier ones. One already held needs its key to compare.
        let held = self
            .keyring
            .joined_latest(&project)
            .map_or(0, |(_, held, _)| held.get());
        if update.epoch > held.saturating_add(1) {
            return Ok(Verdict::Wait);
        }
        // 6. It opens, with no trailing bytes, for this project and epoch.
        let content = match sealed.open(&seed, &project) {
            Ok(content) => content,
            Err(error @ (KeyUpdateError::WrongEpoch | KeyUpdateError::WrongProject)) => {
                return fault(KeyUpdateFault::Sender(error.to_string()));
            }
            Err(error) => return fault(KeyUpdateFault::Unreadable(error)),
        };
        if update.epoch <= held {
            let same = self
                .keyring
                .key(&project, epoch)
                .is_some_and(|key| key.expose() == content.content_key.expose());
            return if same {
                Ok(Verdict::Delete)
            } else {
                fault(KeyUpdateFault::Sender(format!(
                    "it carries another key for epoch {} than this account holds",
                    update.epoch
                )))
            };
        }
        Ok(Verdict::Apply { project, content })
    }

    /// Appends keyring type `05` with `key` for `epoch` of a joined project,
    /// with the keyring's condition, until the confirmed keyring holds a key
    /// for the epoch. Another device of the account may append the same
    /// record first; a different key there is a keyring conflict.
    pub(super) fn append_later_key(
        &mut self,
        project: [u8; 16],
        epoch: KeyEpoch,
        key: &ProjectKey,
        random: &mut impl SecureRandom,
    ) -> Result<(), SyncError> {
        let held = |engine: &Self| engine.keyring.key(&project, epoch).is_some();
        for _ in 0..KEYRING_ATTEMPTS {
            self.drop_settled_proposals()?;
            if held(self) {
                break;
            }
            self.propose_sharing_record(
                &SharingRecord::SharedProjectKey {
                    project_id: project,
                    epoch,
                    key: ProjectKey::from_bytes(*key.expose()),
                },
                random,
            )?;
            let proposals: Vec<KeyringEntry> = self
                .store
                .keyring_entries()?
                .into_iter()
                .filter(|entry| entry.seq.is_none())
                .collect();
            self.append_proposals(&proposals)?;
        }
        self.drop_settled_proposals()?;
        match self.keyring.key(&project, epoch) {
            Some(confirmed) if confirmed.expose() == key.expose() => Ok(()),
            Some(_) => Err(SyncError::Keyring(
                "another device of the account confirmed another key for an epoch".to_owned(),
            )),
            None => Err(SyncError::Busy),
        }
    }

    fn delete_key_update(&self, id: &KeyUpdateId) -> Result<(), SyncError> {
        let path = format!("/v1/key-updates/{id}");
        let _: serde_json::Value =
            self.authorized(|token| self.relay.delete(&path, Some(token)))?;
        Ok(())
    }

    /// Shared projects, joined and not left or removed, whose keyring lacks
    /// the key of the roster epoch: a key update has not arrived.
    pub(super) fn waiting_for_keys(&self) -> Result<Vec<ProjectId>, SyncError> {
        let mut waiting = Vec::new();
        for target in self.synced_roster_targets() {
            if target.owner == self.account_id || self.is_removed(&target.project)? {
                continue;
            }
            let chain = self.stored_chain(&target)?;
            let missing = KeyEpoch::new(chain.epoch())
                .is_some_and(|epoch| self.keyring.key(&target.project, epoch).is_none());
            if missing {
                waiting.push(target.project_id());
            }
        }
        Ok(waiting)
    }
}

/// The digest a manifest lists for an envelope of the target's stream.
fn digest(envelope: &Envelope, target: &RosterTarget) -> Result<EnvelopeDigest, SyncError> {
    envelope
        .digest(target.owner)
        .map_err(|error| SyncError::RelayFault(error.to_string()))
}

/// Why an envelope of a closed epoch is rejected.
pub(super) fn not_listed(epoch: u32) -> String {
    format!("its key epoch {epoch} is closed and the cut of that epoch does not list it")
}
