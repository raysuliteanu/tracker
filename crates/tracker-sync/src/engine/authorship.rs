//! Authorship in a shared project (docs/sync-encryption.md, "Authorship";
//! sharing design §6.6): who signed each pulled envelope, and whether that
//! account may write its op, decided alike on every device; and what this
//! device refuses to upload.

use tracker_core::{MemberSet, Op, OpKind, decode_body};
use tracker_proto::{Envelope, RosterAccount};
use tracker_store::Signer;

use super::{
    Route, SyncEngine, place,
    removal::{is_closed, not_listed},
    roster::{RosterTarget, Signers},
};
use crate::{SyncError, Transport};

impl<T: Transport + ?Sized> SyncEngine<'_, T> {
    /// Opens an envelope of a shared stream and applies the rules of
    /// "Authorship" in order. An error stops the stream: the envelope is
    /// not authentic (rule 1 finds no signer after a roster refresh, or a
    /// device certificate is invalid), the roster has a fault, or a key is
    /// missing. `Ok(Err(reason))` is authentic and not applicable: several
    /// accounts qualify and none is selected, or rule 2, 3 or 4 fails. The
    /// signer is returned whenever one account is known.
    pub(super) fn decode_shared(
        &mut self,
        project: [u8; 16],
        route: &Route,
        target: &RosterTarget,
        envelope: &Envelope,
    ) -> Result<(Result<Op, String>, Option<Signer>), SyncError> {
        let header = place(envelope, route.owner, route.stream, false)?;
        let (accounts, chain) = match self.roster_signer(target, envelope, &header)? {
            Signers::Own => {
                let decoded = self.decode_verified(project, route, envelope, &header)?;
                return Ok((decoded, Some(self.own_signer(envelope))));
            }
            Signers::Roster { accounts, chain } => (accounts, *chain),
        };
        let sole = match accounts.as_slice() {
            [account] => Some(signer(account, envelope)),
            _ => None,
        };
        let mut chain = chain;
        // Rule 2's upper bound comes before the key, which no one holds for
        // an epoch that no roster entry names.
        if envelope.key_epoch > chain.epoch() {
            chain = self.refresh_roster(target)?;
            let roster_epoch = chain.epoch();
            if envelope.key_epoch > roster_epoch {
                return Ok((
                    Err(format!(
                        "its key epoch {} is above the roster epoch {roster_epoch}",
                        envelope.key_epoch
                    )),
                    sole,
                ));
            }
        }
        // An epoch that a removal closed holds only what its cut lists. With
        // no verified cut, the stream waits, after one refresh of the roster
        // and its manifests.
        if is_closed(&chain, envelope.key_epoch) {
            let mut listed = self.manifest_lists(target, envelope)?;
            if listed.is_none() {
                chain = self.refresh_roster(target)?;
                listed = self.manifest_lists(target, envelope)?;
            }
            match listed {
                None => return Err(SyncError::RemovalInProgress),
                Some(false) => return Ok((Err(not_listed(envelope.key_epoch)), sole)),
                Some(true) => {}
            }
        }
        let op = match self.decode_verified(project, route, envelope, &header)? {
            Ok(op) => op,
            Err(reason) => return Ok((Err(reason), sole)),
        };
        let owner = chain.owner();
        // Rule 1's tie-break: the member whose person is the actor, else the
        // owner.
        let chosen = match accounts.as_slice() {
            [account] => Some(account),
            _ => accounts
                .iter()
                .find(|account| {
                    account.account_id != owner
                        && account.person_id.as_bytes() == op.actor.as_bytes()
                })
                .or_else(|| accounts.iter().find(|account| account.account_id == owner)),
        };
        let Some(chosen) = chosen else {
            return Ok((
                Err(
                    "several roster accounts certify its device key and none is selected"
                        .to_owned(),
                ),
                None,
            ));
        };
        let signer_record = Some(signer(chosen, envelope));
        let is_owner = chosen.account_id == owner;
        // Rule 2: the epoch lies in one of the signer's ranges; the owner's
        // starts at epoch 1 and never closes.
        if !chain
            .membership(&chosen.account_id)
            .iter()
            .any(|range| range.contains(envelope.key_epoch))
        {
            return Ok((
                Err(format!(
                    "its key epoch {} is not in its signer's membership",
                    envelope.key_epoch
                )),
                signer_record,
            ));
        }
        match may_write(&op, chosen.person_id.as_bytes(), is_owner) {
            Ok(()) => Ok((Ok(op), signer_record)),
            Err(reason) => Ok((Err(reason), signer_record)),
        }
    }

    /// Whether this device may upload an op of a shared project: the rules
    /// every other device applies to what it pulls, with this account as
    /// signer. Checked before sealing, whatever wrote the op.
    pub(super) fn may_upload(&self, op: &Op, route: &Route) -> bool {
        self.keyring
            .identity()
            .is_some_and(|(person, _)| may_write(op, &person, !route.joined).is_ok())
    }
}

fn signer(account: &RosterAccount, envelope: &Envelope) -> Signer {
    Signer {
        account: tracker_core::SyncAccountId::from_bytes(*account.account_id.as_bytes()),
        device: tracker_core::DeviceId::from_bytes(*envelope.device.as_bytes()),
    }
}

/// Rules 3 and 4: whether the signer, an account with person `person` that
/// is the owner or a member, may write `op`. A member's op has its person
/// as actor; the owner may use any actor. Rule 4 waits for an op of a kind
/// or version this version does not understand, which the fold skips.
fn may_write(op: &Op, person: &[u8; 16], is_owner: bool) -> Result<(), String> {
    if !is_owner && op.actor.as_bytes() != person {
        return Err("its actor is not its signer's person, and the signer is a member".to_owned());
    }
    if !op.is_supported() {
        return Ok(());
    }
    match &op.kind {
        OpKind::TaskCreate
        | OpKind::TaskSet
        | OpKind::TaskLabel
        | OpKind::DepAdd
        | OpKind::DepRemove
        | OpKind::Unknown(_) => Ok(()),
        OpKind::ProjectCreate
        | OpKind::ProjectSet
        | OpKind::MemberInvite
        | OpKind::MemberRemove => {
            if is_owner {
                Ok(())
            } else {
                Err(format!("a member may not write {}", op.kind.as_str()))
            }
        }
        OpKind::MemberSet => match decode_body::<MemberSet>(op) {
            Ok(body) if body.person.as_bytes() == person => Ok(()),
            Ok(_) => Err("its member.set is for another person than its signer's".to_owned()),
            Err(_) => Err("its body is invalid for its kind and version".to_owned()),
        },
    }
}

#[cfg(test)]
mod tests {
    use tracker_core::{ActorId, DeviceId, Hlc, OpId, ProjectId, encode_body};

    use super::*;

    const ME: [u8; 16] = [1; 16];
    const OTHER: [u8; 16] = [2; 16];

    fn op(kind: OpKind, kind_ver: u16, actor: [u8; 16], body: Vec<u8>) -> Op {
        let device = DeviceId::from_bytes([3; 16]);
        Op {
            id: OpId::from_bytes([4; 16]),
            device,
            actor: ActorId::from_bytes(actor),
            hlc: Hlc::new(1, 0, device),
            project: ProjectId::from_bytes([5; 16]),
            kind,
            kind_ver,
            body,
        }
    }

    fn member_set(person: [u8; 16]) -> Vec<u8> {
        encode_body(&MemberSet {
            person: tracker_core::AccountId::from_bytes(person),
            name: Some("Dana".to_owned()),
            left: None,
        })
        .expect("body")
    }

    #[test]
    fn a_member_writes_task_ops_and_its_own_member_set_as_itself() {
        for kind in [
            OpKind::TaskCreate,
            OpKind::TaskSet,
            OpKind::TaskLabel,
            OpKind::DepAdd,
            OpKind::DepRemove,
        ] {
            assert_eq!(
                may_write(&op(kind.clone(), 1, ME, vec![]), &ME, false),
                Ok(())
            );
            assert!(may_write(&op(kind, 1, OTHER, vec![]), &ME, false).is_err());
        }
        assert_eq!(
            may_write(&op(OpKind::MemberSet, 1, ME, member_set(ME)), &ME, false),
            Ok(())
        );
        assert!(may_write(&op(OpKind::MemberSet, 1, ME, member_set(OTHER)), &ME, false).is_err());
    }

    #[test]
    fn only_the_owner_writes_project_ops_invitations_and_removals() {
        for kind in [
            OpKind::ProjectCreate,
            OpKind::ProjectSet,
            OpKind::MemberInvite,
            OpKind::MemberRemove,
        ] {
            assert!(may_write(&op(kind.clone(), 1, ME, vec![]), &ME, false).is_err());
            assert_eq!(may_write(&op(kind, 1, OTHER, vec![]), &ME, true), Ok(()));
        }
    }

    #[test]
    fn the_owner_may_use_any_actor_but_says_only_its_own_name() {
        assert_eq!(
            may_write(&op(OpKind::TaskSet, 1, OTHER, vec![]), &ME, true),
            Ok(())
        );
        assert_eq!(
            may_write(&op(OpKind::MemberSet, 1, OTHER, member_set(ME)), &ME, true),
            Ok(())
        );
        assert!(may_write(&op(OpKind::MemberSet, 1, ME, member_set(OTHER)), &ME, true).is_err());
    }

    #[test]
    fn rule_4_waits_for_a_kind_or_version_not_understood_but_rule_3_does_not() {
        let unknown = OpKind::Unknown("task.react".to_owned());
        assert_eq!(
            may_write(&op(unknown.clone(), 1, ME, vec![]), &ME, false),
            Ok(())
        );
        assert!(may_write(&op(unknown, 1, OTHER, vec![]), &ME, false).is_err());
        assert_eq!(
            may_write(&op(OpKind::ProjectSet, 9, ME, vec![]), &ME, false),
            Ok(()),
            "a later version of project.set is decided by a later version"
        );
        assert_eq!(
            may_write(&op(OpKind::MemberSet, 2, ME, vec![]), &ME, false),
            Ok(())
        );
    }
}
