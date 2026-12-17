use std::collections::BTreeSet;

use rusqlite::{Transaction, TransactionBehavior};
use tracker_core::{AccountId, DeviceId, Entity, Hlc, Op, View, affected_entities, apply};

use crate::{
    Error, Origin, Store,
    identity::{last_hlc_from, local_identity_from, register_identity_to},
    log::{append_op_to, to_i64},
    view::{load_view, refold_affected},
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

    pub fn commit(self) -> Result<(), Error> {
        refold_affected(&self.transaction, self.changed)?;
        self.transaction.commit()?;
        Ok(())
    }
}
