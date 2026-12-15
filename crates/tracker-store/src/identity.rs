use rusqlite::Connection;
use tracker_core::{AccountId, DeviceId, Hlc};
use uuid::Uuid;

use crate::{Error, Store};

impl Store {
    pub fn local_identity(&self) -> Result<Option<(AccountId, DeviceId)>, Error> {
        local_identity_from(self.connection())
    }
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
pub(crate) fn last_hlc_from(connection: &Connection) -> Result<Option<Hlc>, Error> {
    let mut statement = connection.prepare(
        "SELECT wall_ms, counter, device FROM ops
         ORDER BY wall_ms DESC, counter DESC, device DESC LIMIT 1",
    )?;
    let mut rows = statement.query([])?;
    if let Some(row) = rows.next()? {
        let wall_ms =
            u64::try_from(row.get::<_, i64>(0)?).map_err(|_| Error::ValueOutOfRange("wall_ms"))?;
        let device = DeviceId::from(Uuid::parse_str(&row.get::<_, String>(2)?)?);
        Ok(Some(Hlc::new(wall_ms, row.get(1)?, device)))
    } else {
        Ok(None)
    }
}
