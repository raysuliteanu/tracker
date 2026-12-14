use std::collections::BTreeMap;

use anyhow::Context as _;
use serde::{Deserialize, Serialize};
use tracker_store::StorePaths;

const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_project: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            default_project: None,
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
        values
    }

    fn validate(&self) -> anyhow::Result<()> {
        if self.schema_version != SCHEMA_VERSION {
            anyhow::bail!(
                "unsupported config schema version {}; expected 1",
                self.schema_version
            );
        }
        Ok(())
    }
}
