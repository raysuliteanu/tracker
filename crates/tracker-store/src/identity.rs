//! This store's identity: the account and device it writes ops as, and
//! whether it has accepted ops stamped later than the local clock.

use rusqlite::Connection;
use tracker_core::{AccountId, DeviceId, Hlc};
use uuid::Uuid;

use crate::{Error, Store};

impl Store {
    pub fn local_identity(&self) -> Result<Option<(AccountId, DeviceId)>, Error> {
        local_identity_from(self.connection())
    }

    /// Every person ID this store has written ops as: its local account and
    /// each one it adopted since, which `adopt_account` keeps.
    pub fn accounts(&self) -> Result<std::collections::BTreeSet<AccountId>, Error> {
        accounts_from(self.connection())
    }
}

pub(crate) fn accounts_from(
    connection: &Connection,
) -> Result<std::collections::BTreeSet<AccountId>, Error> {
    let mut statement = connection.prepare("SELECT id FROM account")?;
    let ids = statement.query_map([], |row| row.get::<_, String>(0))?;
    ids.map(|id| Ok(AccountId::from(Uuid::parse_str(&id?)?)))
        .collect()
}

pub(crate) fn local_identity_from(
    connection: &Connection,
) -> Result<Option<(AccountId, DeviceId)>, Error> {
    let mut statement = connection.prepare("SELECT id, account FROM device LIMIT 1")?;
    let mut rows = statement.query([])?;
    if let Some(row) = rows.next()? {
        let device = DeviceId::from(Uuid::parse_str(&row.get::<_, String>(0)?)?);
        let account = AccountId::from(Uuid::parse_str(&row.get::<_, String>(1)?)?);
        Ok(Some((account, device)))
    } else {
        Ok(None)
    }
}

pub(crate) fn register_identity_to(
    connection: &Connection,
    account: AccountId,
    device: DeviceId,
) -> Result<(), Error> {
    connection.execute(
        "INSERT INTO account (id) VALUES (?1)",
        [account.to_string()],
    )?;
    connection.execute(
        "INSERT INTO device (id, account) VALUES (?1, ?2)",
        rusqlite::params![device.to_string(), account.to_string()],
    )?;
    Ok(())
}

/// The newest timestamp across every device, so the local clock absorbs remote ones.
/// Accepted ops that are still in the future are ignored, so that accepting
/// one bad clock's op does not move this device's clock too.
pub(crate) fn last_hlc_from(connection: &Connection) -> Result<Option<Hlc>, Error> {
    let mut statement = connection.prepare(
        "SELECT wall_ms, counter, device FROM ops
         WHERE wall_ms <= ?1 OR id NOT IN (SELECT op_id FROM accepted_future)
         ORDER BY wall_ms DESC, counter DESC, device DESC LIMIT 1",
    )?;
    let mut rows = statement.query([crate::log::to_i64(now_ms(), "wall_ms")?])?;
    if let Some(row) = rows.next()? {
        let wall_ms =
            u64::try_from(row.get::<_, i64>(0)?).map_err(|_| Error::ValueOutOfRange("wall_ms"))?;
        let device = DeviceId::from(Uuid::parse_str(&row.get::<_, String>(2)?)?);
        Ok(Some(Hlc::new(wall_ms, row.get(1)?, device)))
    } else {
        Ok(None)
    }
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

impl Store {
    /// Whether an accepted op is still in the future. A local change can then
    /// lose to it, so callers check before appending.
    pub fn has_accepted_future(&self) -> Result<bool, Error> {
        has_accepted_future_from(self.connection())
    }
}

pub(crate) fn has_accepted_future_from(connection: &Connection) -> Result<bool, Error> {
    Ok(connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM ops JOIN accepted_future ON ops.id = accepted_future.op_id
                        WHERE ops.wall_ms > ?1)",
        [crate::log::to_i64(now_ms(), "wall_ms")?],
        |row| row.get(0),
    )?)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use tracker_core::{AccountId, DeviceId};

    use crate::Store;

    #[test]
    fn adopting_an_account_keeps_the_former_one() {
        let temp = tempfile::tempdir().expect("temp directory");
        let mut store =
            Store::open(temp.path().join("tracker.sqlite3")).expect("store should open");
        assert_eq!(store.accounts().expect("accounts"), BTreeSet::new());
        let local = AccountId::from_bytes([1; 16]);
        let person = AccountId::from_bytes([2; 16]);
        let write = store.begin_write().expect("write");
        write
            .ensure_identity(local, DeviceId::from_bytes([3; 16]))
            .expect("identity");
        write.adopt_account(person).expect("adopt");
        write.commit().expect("commit");

        assert_eq!(
            store.local_identity().expect("identity").map(|(id, _)| id),
            Some(person)
        );
        assert_eq!(
            store.accounts().expect("accounts"),
            BTreeSet::from([local, person])
        );
    }
}
