use std::path::PathBuf;

use directories::BaseDirs;

use crate::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorePaths {
    home: PathBuf,
}

impl StorePaths {
    pub fn new(home: impl Into<PathBuf>) -> Self {
        Self { home: home.into() }
    }

    pub fn discover() -> Result<Self, Error> {
        if let Some(home) = std::env::var_os("TRACKER_HOME") {
            return Ok(Self::new(home));
        }
        let base = BaseDirs::new().ok_or(Error::HomeNotFound)?;
        Ok(Self::new(base.data_dir().join("tracker")))
    }

    pub fn home(&self) -> &std::path::Path {
        &self.home
    }

    pub fn database(&self) -> PathBuf {
        self.home.join("tracker.sqlite3")
    }

    pub fn config(&self) -> PathBuf {
        self.home.join("config.toml")
    }
}
