//! The config file (`config.toml`) and the per-directory `.tracker.toml`: the
//! default project, the date format and the sync poll interval, loaded and
//! checked for every front end.

use std::collections::BTreeMap;

use anyhow::Context as _;
use serde::{Deserialize, Serialize};
use tracker_store::StorePaths;

const SCHEMA_VERSION: u32 = 1;
/// How often the daemon syncs when nothing wakes it, in seconds.
const DEFAULT_SYNC_POLL_SECONDS: u32 = 300;
const SYNC_POLL_SECONDS: std::ops::RangeInclusive<u32> = 15..=86_400;
const SYNC_POLL_HELP: &str = "sync_poll must be a duration from 15s to 1d, such as 30s, 5m or 2h";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_project: Option<String>,
    /// How often the daemon syncs, as a duration such as `5m` (TRK-133).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_poll: Option<String>,
    /// The old name of `sync_poll`, in seconds. Read, then written as
    /// `sync_poll` the next time the config is saved.
    #[serde(default, skip_serializing)]
    sync_poll_seconds: Option<u32>,
    /// Where the database and other data live, if not the platform default.
    /// Read by `StorePaths::discover`; edited in the file, since the data
    /// must be moved with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_dir: Option<String>,
    /// How dates are shown and typed: YYYY-MM-DD (the default), DD-MM-YYYY
    /// or MM-DD-YYYY.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date_format: Option<String>,
    /// The TUI's palette: auto, dark or light (TRK-178).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tui_theme: Option<String>,
    /// TUI colours for single roles, such as `active=cyan,focus=#00aa00`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tui_colors: Option<String>,
    /// The display name that the people of shared projects see (sharing
    /// design §6.7). Sharing needs it; it never leaves this device otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// The name of the file that sets the project for a directory tree (TRK-149).
pub const PROJECT_FILE: &str = ".tracker.toml";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectFileContents {
    project: String,
}

/// The nearest `.tracker.toml` above the working directory, and the project
/// it names.
#[derive(Debug, Clone)]
pub struct ProjectFile {
    pub path: std::path::PathBuf,
    pub project: String,
}

impl ProjectFile {
    /// Finds the nearest project file, from the working directory up to the
    /// root. `TRACKER_NO_PROJECT_FILE` (any non-empty value) turns the lookup
    /// off, as the repository's cargo config does for tests and dev builds.
    pub fn find() -> anyhow::Result<Option<Self>> {
        if std::env::var_os("TRACKER_NO_PROJECT_FILE").is_some_and(|value| !value.is_empty()) {
            return Ok(None);
        }
        let Ok(start) = std::env::current_dir() else {
            return Ok(None);
        };
        for dir in start.ancestors() {
            let path = dir.join(PROJECT_FILE);
            let text = match std::fs::read_to_string(&path) {
                Ok(text) => text,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => {
                    return Err(error).with_context(|| format!("read {}", path.display()));
                }
            };
            let contents: ProjectFileContents = toml::from_str(&text).map_err(|error| {
                crate::error::AppError::usage(format!(
                    "{} is not valid: {}",
                    path.display(),
                    error.message()
                ))
            })?;
            return Ok(Some(Self {
                path,
                project: contents.project,
            }));
        }
        Ok(None)
    }
}

/// Where the default project comes from, when no `--project` is given.
#[derive(Debug, Clone)]
pub enum DefaultProject {
    File(ProjectFile),
    Config(String),
}

impl DefaultProject {
    /// The nearest project file, else `default_project` in the config.
    pub fn find(paths: &StorePaths) -> anyhow::Result<Option<Self>> {
        if let Some(file) = ProjectFile::find()? {
            return Ok(Some(Self::File(file)));
        }
        Ok(Config::load(paths)?.default_project.map(Self::Config))
    }

    pub fn project(&self) -> &str {
        match self {
            Self::File(file) => &file.project,
            Self::Config(project) => project,
        }
    }

    /// The error when the project it names does not exist.
    pub fn not_found(&self) -> String {
        match self {
            Self::File(file) => format!(
                "the project \"{}\" set in {} was not found; pass --project, or change that file",
                file.project,
                file.path.display()
            ),
            Self::Config(project) => format!(
                "the default project \"{project}\" set in the config was not found; \
                 pass --project, or change it with tracker config set default_project <project>"
            ),
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            default_project: None,
            sync_poll: None,
            sync_poll_seconds: None,
            data_dir: None,
            date_format: None,
            tui_theme: None,
            tui_colors: None,
            name: None,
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
        let mut config: Self = toml::from_str(&text).context("parse Tracker config")?;
        config.validate()?;
        if let Some(seconds) = config.sync_poll_seconds.take()
            && config.sync_poll.is_none()
        {
            config.sync_poll = Some(format_duration(seconds));
        }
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
        values.insert("tui_theme".to_owned(), self.tui_theme().name().to_owned());
        values.insert(
            "tui_colors".to_owned(),
            self.tui_colors()
                .map(|colors| crate::theme::format_colors(&colors))
                .unwrap_or_default(),
        );
        values.insert("name".to_owned(), self.name.clone().unwrap_or_default());
        values.insert(
            "sync_poll".to_owned(),
            format_duration(self.sync_poll_seconds()),
        );
        values
    }

    pub fn tui_theme(&self) -> crate::theme::ThemeMode {
        self.tui_theme
            .as_deref()
            .and_then(|mode| mode.parse().ok())
            .unwrap_or_default()
    }

    /// The `tui_colors` overrides by role; a bad value is caught on load.
    pub fn tui_colors(&self) -> Option<std::collections::BTreeMap<String, String>> {
        self.tui_colors
            .as_deref()
            .and_then(|colors| crate::theme::parse_colors(colors).ok())
    }

    pub fn date_format(&self) -> tracker_core::DateFormat {
        self.date_format
            .as_deref()
            .and_then(|format| format.parse().ok())
            .unwrap_or_default()
    }

    pub fn sync_poll_seconds(&self) -> u32 {
        self.sync_poll
            .as_deref()
            .and_then(parse_duration)
            .or(self.sync_poll_seconds)
            .unwrap_or(DEFAULT_SYNC_POLL_SECONDS)
    }

    /// Parses and checks a `sync_poll` value, returning it normalized.
    pub fn parse_sync_poll(value: &str) -> anyhow::Result<String> {
        parse_duration(value)
            .filter(|seconds| SYNC_POLL_SECONDS.contains(seconds))
            .map(format_duration)
            .ok_or_else(|| anyhow::anyhow!("{SYNC_POLL_HELP}, not {value:?}"))
    }

    /// Checks a display name as `member.set` will carry it.
    pub fn parse_name(value: &str) -> anyhow::Result<String> {
        tracker_core::validate_display_name(value)?;
        Ok(value.to_owned())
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
        if let Some(value) = &self.sync_poll {
            Self::parse_sync_poll(value)?;
        }
        if let Some(mode) = &self.tui_theme {
            mode.parse::<crate::theme::ThemeMode>()?;
        }
        if let Some(colors) = &self.tui_colors {
            crate::theme::parse_colors(colors)?;
        }
        if let Some(format) = &self.date_format {
            format.parse::<tracker_core::DateFormat>()?;
        }
        if let Some(name) = &self.name {
            Self::parse_name(name)?;
        }
        if let Some(data_dir) = &self.data_dir
            && !(data_dir.starts_with("~/") || std::path::Path::new(data_dir).is_absolute())
        {
            anyhow::bail!("data_dir must be an absolute path or start with ~/, not {data_dir:?}");
        }
        Ok(())
    }
}

/// Seconds from one number and one unit: `s`, `m`, `h` or `d`.
fn parse_duration(value: &str) -> Option<u32> {
    let (count, unit) = value.split_at_checked(value.len().checked_sub(1)?)?;
    if count.is_empty() || !count.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let seconds_per_unit = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3_600,
        "d" => 86_400,
        _ => return None,
    };
    count.parse::<u32>().ok()?.checked_mul(seconds_per_unit)
}

/// The largest whole unit: 300 seconds is `5m`, 90 seconds stays `90s`.
fn format_duration(seconds: u32) -> String {
    match seconds {
        0 => "0s".to_owned(),
        _ if seconds.is_multiple_of(86_400) => format!("{}d", seconds / 86_400),
        _ if seconds.is_multiple_of(3_600) => format!("{}h", seconds / 3_600),
        _ if seconds.is_multiple_of(60) => format!("{}m", seconds / 60),
        _ => format!("{seconds}s"),
    }
}
