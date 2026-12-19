use std::collections::BTreeMap;

use anyhow::Context as _;
use serde::{Deserialize, Serialize};
use tracker_store::StorePaths;

const SCHEMA_VERSION: u32 = 1;
/// How often the daemon syncs when nothing wakes it, in seconds.
const DEFAULT_SYNC_POLL_SECONDS: u32 = 300;
const SYNC_POLL_SECONDS: std::ops::RangeInclusive<u32> = 15..=86_400;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_poll_seconds: Option<u32>,
    /// Where the database and other data live, if not the platform default.
    /// Read by `StorePaths::discover`; edited in the file, since the data
    /// must be moved with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_dir: Option<String>,
    /// How dates are shown and typed: YYYY-MM-DD (the default), DD-MM-YYYY
    /// or MM-DD-YYYY.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date_format: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            default_project: None,
            sync_poll_seconds: None,
            data_dir: None,
            date_format: None,
        }
    }
}

impl Config {
    pub fn load(paths: &StorePaths) -> anyhow::Result<Self> {
        let path = paths.config();
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error).context("read Tracker config"),
        };
        let config: Self = toml::from_str(&text).context("parse Tracker config")?;
        config.validate()?;
        Ok(config)
    }

    pub fn save(&self, paths: &StorePaths) -> anyhow::Result<()> {
        self.validate()?;
        let path = paths.config();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, toml::to_string_pretty(self)?)?;
        Ok(())
    }

    pub fn values(&self) -> BTreeMap<String, String> {
        let mut values =
            BTreeMap::from([("schema_version".to_owned(), self.schema_version.to_string())]);
        if let Some(project) = &self.default_project {
            values.insert("default_project".to_owned(), project.clone());
        }
        if let Some(data_dir) = &self.data_dir {
            values.insert("data_dir".to_owned(), data_dir.clone());
        }
        values.insert(
            "date_format".to_owned(),
            self.date_format().name().to_owned(),
        );
        values.insert(
            "sync_poll_seconds".to_owned(),
            self.sync_poll_seconds().to_string(),
        );
        values
    }

    pub fn date_format(&self) -> tracker_core::DateFormat {
        self.date_format
            .as_deref()
            .and_then(|format| format.parse().ok())
            .unwrap_or_default()
    }

    pub fn sync_poll_seconds(&self) -> u32 {
        self.sync_poll_seconds.unwrap_or(DEFAULT_SYNC_POLL_SECONDS)
    }

    /// Parses and checks a `sync_poll_seconds` value.
    pub fn parse_sync_poll_seconds(value: &str) -> Option<u32> {
        value
            .parse()
            .ok()
            .filter(|seconds| SYNC_POLL_SECONDS.contains(seconds))
    }

    fn validate(&self) -> anyhow::Result<()> {
        if self.schema_version != SCHEMA_VERSION {
            anyhow::bail!(
                "unsupported config schema version {}; expected 1",
                self.schema_version
            );
        }
        if let Some(seconds) = self.sync_poll_seconds
            && !SYNC_POLL_SECONDS.contains(&seconds)
        {
            anyhow::bail!("sync_poll_seconds must be from 15 to 86400, not {seconds}");
        }
        if let Some(format) = &self.date_format {
            format.parse::<tracker_core::DateFormat>()?;
        }
        if let Some(data_dir) = &self.data_dir
            && !(data_dir.starts_with("~/") || std::path::Path::new(data_dir).is_absolute())
        {
            anyhow::bail!("data_dir must be an absolute path or start with ~/, not {data_dir:?}");
        }
        Ok(())
    }
}
