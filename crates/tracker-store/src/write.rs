//! Write transactions: one lock on the store while a command checks the view,
//! appends its ops and updates the views, committed all at once or not at all.

use std::collections::BTreeSet;

use rusqlite::{OptionalExtension as _, Transaction, TransactionBehavior};
use tracker_core::{AccountId, DeviceId, Entity, Hlc, Op, View, affected_entities, apply};

use crate::{
    Error, Origin, Store,
    identity::{last_hlc_from, local_identity_from, register_identity_to},
    log::{append_op_to, to_i64},
    view::{load_view, refold_affected, refold_all},
};

/// Holds the write lock from the first read to the commit, so a command checks
/// the same state that it changes. Dropping it discards everything.
pub struct WriteTransaction<'a> {
    transaction: Transaction<'a>,
    view: View,
    changed: BTreeSet<Entity>,
}

impl Store {
    pub fn begin_write(&mut self) -> Result<WriteTransaction<'_>, Error> {
        let transaction = self
            .connection_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let view = load_view(&transaction, false)?;
        Ok(WriteTransaction {
            transaction,
            view,
            changed: BTreeSet::new(),
        })
    }
}

impl WriteTransaction<'_> {
    /// The current state, including ops appended to this transaction.
    pub fn view(&self) -> &View {
        &self.view
    }

    pub fn last_hlc(&self) -> Result<Option<Hlc>, Error> {
        last_hlc_from(&self.transaction)
    }

    /// Returns the stored identity, or stores the given one if there is none.
    pub fn ensure_identity(
        &self,
        account: AccountId,
        device: DeviceId,
    ) -> Result<(AccountId, DeviceId), Error> {
        if let Some(identity) = local_identity_from(&self.transaction)? {
            return Ok(identity);
        }
        register_identity_to(&self.transaction, account, device)?;
        Ok((account, device))
    }

    pub fn local_identity(&self) -> Result<Option<(AccountId, DeviceId)>, Error> {
        local_identity_from(&self.transaction)
    }

    /// The view with field metadata, which `view` leaves out.
    pub fn view_with_meta(&self) -> Result<View, Error> {
        load_view(&self.transaction, true)
    }

    pub fn has_accepted_future(&self) -> Result<bool, Error> {
        crate::identity::has_accepted_future_from(&self.transaction)
    }

    pub fn account_inbox(&self) -> Result<Option<tracker_core::ProjectId>, Error> {
        crate::sync::account_inbox_from(&self.transaction)
    }

    /// The local project aliases; see `Store::project_aliases`.
    pub fn project_aliases(
        &self,
    ) -> Result<std::collections::BTreeMap<tracker_core::ProjectId, String>, Error> {
        crate::sharing::project_aliases_from(&self.transaction)
    }

    /// The shared projects; see `Store::shared_projects`.
    pub fn shared_projects(&self) -> Result<Vec<crate::SharedProject>, Error> {
        crate::sharing::shared_projects_from(&self.transaction)
    }

    /// The people of the shared projects; see `Store::shared_people`.
    pub fn shared_people(&self) -> Result<Vec<crate::SharedPerson>, Error> {
        crate::sharing::shared_people_from(&self.transaction)
    }

    /// Every person ID this store has written ops as; see `Store::accounts`.
    pub fn accounts(&self) -> Result<std::collections::BTreeSet<AccountId>, Error> {
        crate::identity::accounts_from(&self.transaction)
    }

    /// Replaces the local account ID with a sync account's person ID, so that
    /// new ops and projects use it. Existing ops keep their actor unless
    /// `restamp_actor` replaced it first.
    pub fn adopt_account(&self, person: AccountId) -> Result<(), Error> {
        self.transaction.execute(
            "INSERT OR IGNORE INTO account (id) VALUES (?1)",
            [person.to_string()],
        )?;
        self.transaction
            .execute("UPDATE device SET account = ?1", [person.to_string()])?;
        Ok(())
    }

    /// Replaces the local account ID with `person` as the actor of every op
    /// that names it, for a store that joins an account, before it adopts the
    /// ID (ADR 0022). Nothing else in an op changes. Refuses if such an op may
    /// have left the device, since another device could then hold it with the
    /// former actor.
    pub fn restamp_actor(&mut self, person: AccountId) -> Result<(), Error> {
        let Some((former, _)) = local_identity_from(&self.transaction)? else {
            return Ok(());
        };
        if former == person {
            return Ok(());
        }
        // Evidence that an op was sent: its envelope was sealed for a push,
        // the relay's copy is kept, or, once enrolled, it has left the
        // outbox, which enrollment fills with every op in the log.
        let sent: Option<String> = self
            .transaction
            .query_row(
                "SELECT id FROM ops WHERE actor = ?1 AND (
                     id IN (SELECT op_id FROM outbox WHERE envelope IS NOT NULL)
                     OR id IN (SELECT op_id FROM sync_kept_envelopes)
                     OR id IN (SELECT op_id FROM sync_own_envelopes)
                     OR id IN (SELECT op_id FROM sync_signers)
                     OR (EXISTS (SELECT 1 FROM sync_enrollment)
                         AND id NOT IN (SELECT op_id FROM outbox)))
                 ORDER BY wall_ms, counter, device, id LIMIT 1",
                [former.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(op) = sent {
            return Err(Error::ActorAlreadySent(tracker_core::OpId::from(
                uuid::Uuid::parse_str(&op)?,
            )));
        }
        // The log is otherwise append-only; the trigger that enforces it is
        // lifted for this one update and restored as it was.
        let trigger: String = self.transaction.query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'trigger' AND name = 'ops_no_update'",
            [],
            |row| row.get(0),
        )?;
        self.transaction
            .execute_batch("DROP TRIGGER ops_no_update")?;
        self.transaction.execute(
            "UPDATE ops SET actor = ?2 WHERE actor = ?1",
            [former.to_string(), person.to_string()],
        )?;
        self.transaction.execute_batch(&trigger)?;
        // Nothing in the view holds an actor today; refolding keeps it right
        // if that changes, and a join happens once.
        refold_all(&self.transaction)?;
        self.view = load_view(&self.transaction, false)?;
        Ok(())
    }

    /// Appends a local op, which must be newer than every op in the log.
    pub fn append(&mut self, op: &Op, received_at: u64) -> Result<(), Error> {
        append_op_to(&self.transaction, op, Origin::Local, received_at)?;
        self.transaction.execute(
            "INSERT INTO outbox (op_id, created_at) VALUES (?1, ?2)",
            rusqlite::params![op.id.to_string(), to_i64(received_at, "received_at")?],
        )?;
        apply(&mut self.view, op)?;
        self.changed.extend(affected_entities(op));
        Ok(())
    }

    /// Records an invitation's `member.invite` op in the transaction that
    /// appends it, so an interrupted invitation never emits a second one.
    pub fn mark_invitation_emitted(
        &self,
        invite_id: &[u8; 32],
        op: tracker_core::OpId,
    ) -> Result<(), Error> {
        crate::sharing::advance_invitation(
            &self.transaction,
            invite_id,
            crate::InvitationStep::InviteEmitted,
            Some(op),
            None,
        )
    }

    /// Forgets a removal whose cut is appended, in the transaction that
    /// appends its `member.remove` op, so an interrupted removal never emits
    /// a second one.
    pub fn complete_removal(&self, project: tracker_core::ProjectId) -> Result<(), Error> {
        crate::sharing::advance_removal_in(&self.transaction, project, None)
    }

    pub fn commit(self) -> Result<(), Error> {
        refold_affected(&self.transaction, self.changed)?;
        self.transaction.commit()?;
        Ok(())
    }
}
