use tracker_core::{AccountId, DeviceId, Hlc};
use uuid::Uuid;

use crate::{Error, Store};

impl Store {
    pub fn local_identity(&self) -> Result<Option<(AccountId, DeviceId)>, Error> {
        let mut statement = self
            .connection()
            .prepare("SELECT id, account FROM device LIMIT 1")?;
        let mut rows = statement.query([])?;
        if let Some(row) = rows.next()? {
            let device = DeviceId::from(Uuid::parse_str(&row.get::<_, String>(0)?)?);
            let account = AccountId::from(Uuid::parse_str(&row.get::<_, String>(1)?)?);
            Ok(Some((account, device)))
        } else {
            Ok(None)
        }
    }

    pub fn register_identity(&self, account: AccountId, device: DeviceId) -> Result<(), Error> {
        let transaction = self.connection().unchecked_transaction()?;
        transaction.execute(
            "INSERT INTO account (id) VALUES (?1)",
            [account.to_string()],
        )?;
        transaction.execute(
            "INSERT INTO device (id, account) VALUES (?1, ?2)",
            rusqlite::params![device.to_string(), account.to_string()],
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub fn last_hlc(&self, device: DeviceId) -> Result<Option<Hlc>, Error> {
        let mut statement = self.connection().prepare(
            "SELECT wall_ms, counter FROM ops WHERE device = ?1
             ORDER BY wall_ms DESC, counter DESC LIMIT 1",
        )?;
        let mut rows = statement.query([device.to_string()])?;
        if let Some(row) = rows.next()? {
            let wall_ms = u64::try_from(row.get::<_, i64>(0)?)
                .map_err(|_| Error::ValueOutOfRange("wall_ms"))?;
            Ok(Some(Hlc::new(wall_ms, row.get(1)?, device)))
        } else {
            Ok(None)
        }
    }
}
