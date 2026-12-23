//! Where the database, config and secrets live on each platform (the XDG
//! directories on Linux), and the `TRACKER_HOME` and `data_dir` overrides
//! (ADR 0010).

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

use directories::BaseDirs;

use crate::Error;

/// Where Tracker keeps its files. Config (`config.toml` only) and data (the
/// database, device secrets, daemon log, lock and socket) are separate, so a
/// config directory kept in a dotfile repository never holds secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorePaths {
    config_dir: PathBuf,
    data_dir: PathBuf,
}

/// Which platform's conventions to follow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    MacOs,
    /// Linux and other Unix systems: the XDG base directories.
    Xdg,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Xdg
        }
    }
}

impl StorePaths {
    /// Everything in one directory, as `TRACKER_HOME` asks.
    pub fn new(home: impl Into<PathBuf>) -> Self {
        let home = home.into();
        Self {
            config_dir: home.clone(),
            data_dir: home,
        }
    }

    pub fn discover() -> Result<Self, Error> {
        Self::discover_with(true)
    }

    /// As `discover`, but never moves a `config.toml` that an older version
    /// left in the data directory, so it writes nothing: for checks such as
    /// `tracker doctor`.
    pub fn discover_read_only() -> Result<Self, Error> {
        Self::discover_with(false)
    }

    fn discover_with(move_legacy: bool) -> Result<Self, Error> {
        let home = BaseDirs::new()
            .ok_or(Error::HomeNotFound)?
            .home_dir()
            .to_owned();
        let env = |name: &str| std::env::var_os(name);
        let paths = Self::locate(&env, &home, Platform::current(), &|path| path.exists())?;
        if std::env::var_os("TRACKER_HOME").is_some() {
            return Ok(paths);
        }
        if move_legacy {
            let legacy = default_data_dir(&env, &home, Platform::current()).join(CONFIG_FILE);
            move_legacy_config(&legacy, &paths.config())?;
        }
        paths.with_configured_data_dir(&home)
    }

    /// The directories for this environment, before `data_dir` in the
    /// config is applied. `exists` reports whether a file exists.
    pub fn locate(
        env: &dyn Fn(&str) -> Option<OsString>,
        home: &Path,
        platform: Platform,
        exists: &dyn Fn(&Path) -> bool,
    ) -> Result<Self, Error> {
        if let Some(home) = env("TRACKER_HOME") {
            return Ok(Self::new(home));
        }
        let shared_config = home.join(".config/tracker");
        let config_dir = match (absolute(env("XDG_CONFIG_HOME")), platform) {
            (Some(config), _) => config.join("tracker"),
            (None, Platform::Xdg) => shared_config,
            // On macOS too when it already exists, so one dotfile layout
            // serves both platforms.
            (None, Platform::MacOs) if exists(&shared_config.join(CONFIG_FILE)) => shared_config,
            (None, Platform::MacOs) => application_support(home),
        };
        Ok(Self {
            config_dir,
            data_dir: default_data_dir(env, home, platform),
        })
    }

    /// Applies `data_dir` from the config file, if it sets one. `~/` is the
    /// user's home directory; other paths must be absolute.
    pub fn with_configured_data_dir(self, home: &Path) -> Result<Self, Error> {
        let text = match std::fs::read_to_string(self.config()) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(self),
            Err(error) => return Err(error.into()),
        };
        let table: toml::Table = toml::from_str(&text).map_err(|error| {
            Error::Config(format!(
                "{} is not valid TOML: {error}",
                self.config().display()
            ))
        })?;
        let Some(value) = table.get("data_dir") else {
            return Ok(self);
        };
        let data_dir = value
            .as_str()
            .map(|text| match text.strip_prefix("~/") {
                Some(rest) => home.join(rest),
                None => PathBuf::from(text),
            })
            .filter(|path| path.is_absolute())
            .ok_or_else(|| {
                Error::Config(format!(
                    "data_dir in {} must be an absolute path or start with ~/",
                    self.config().display()
                ))
            })?;
        Ok(Self { data_dir, ..self })
    }

    /// The data directory: the database, device secrets and daemon files.
    pub fn home(&self) -> &Path {
        &self.data_dir
    }

    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    pub fn database(&self) -> PathBuf {
        self.data_dir.join("tracker.sqlite3")
    }

    pub fn config(&self) -> PathBuf {
        self.config_dir.join(CONFIG_FILE)
    }
}

const CONFIG_FILE: &str = "config.toml";

fn application_support(home: &Path) -> PathBuf {
    home.join("Library/Application Support/tracker")
}

fn default_data_dir(
    env: &dyn Fn(&str) -> Option<OsString>,
    home: &Path,
    platform: Platform,
) -> PathBuf {
    match platform {
        Platform::MacOs => application_support(home),
        Platform::Xdg => absolute(env("XDG_DATA_HOME"))
            .unwrap_or_else(|| home.join(".local/share"))
            .join("tracker"),
    }
}

/// The XDG specification ignores relative paths in its variables.
fn absolute(value: Option<OsString>) -> Option<PathBuf> {
    value.map(PathBuf::from).filter(|path| path.is_absolute())
}

/// Moves a `config.toml` that older versions kept in the data directory to
/// the config directory, unless one is already there.
fn move_legacy_config(legacy: &Path, config: &Path) -> Result<(), Error> {
    if legacy == config || !legacy.exists() || config.exists() {
        return Ok(());
    }
    if let Some(parent) = config.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // A copy, then a removal, also works across file systems.
    std::fs::copy(legacy, config)?;
    std::fs::remove_file(legacy)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn locate(vars: &[(&str, &str)], platform: Platform, existing: &[&str]) -> StorePaths {
        let vars: HashMap<String, OsString> = vars
            .iter()
            .map(|(name, value)| ((*name).to_owned(), OsString::from(value)))
            .collect();
        let existing: Vec<PathBuf> = existing.iter().map(PathBuf::from).collect();
        StorePaths::locate(
            &|name| vars.get(name).cloned(),
            Path::new("/home/u"),
            platform,
            &|path| existing.iter().any(|file| file == path),
        )
        .expect("locate")
    }

    #[test]
    fn linux_uses_the_xdg_config_and_data_directories() {
        let paths = locate(&[], Platform::Xdg, &[]);
        assert_eq!(
            paths.config(),
            Path::new("/home/u/.config/tracker/config.toml")
        );
        assert_eq!(
            paths.database(),
            Path::new("/home/u/.local/share/tracker/tracker.sqlite3")
        );

        let paths = locate(
            &[("XDG_CONFIG_HOME", "/cfg"), ("XDG_DATA_HOME", "/data")],
            Platform::Xdg,
            &[],
        );
        assert_eq!(paths.config(), Path::new("/cfg/tracker/config.toml"));
        assert_eq!(paths.database(), Path::new("/data/tracker/tracker.sqlite3"));

        let relative = locate(
            &[("XDG_CONFIG_HOME", "cfg"), ("XDG_DATA_HOME", "data")],
            Platform::Xdg,
            &[],
        );
        assert_eq!(
            relative,
            locate(&[], Platform::Xdg, &[]),
            "relative values are ignored"
        );
    }

    #[test]
    fn macos_uses_application_support_unless_a_shared_config_exists() {
        let support = "/home/u/Library/Application Support/tracker";
        let paths = locate(&[], Platform::MacOs, &[]);
        assert_eq!(paths.config(), Path::new(support).join("config.toml"));
        assert_eq!(paths.database(), Path::new(support).join("tracker.sqlite3"));

        let shared = locate(
            &[],
            Platform::MacOs,
            &["/home/u/.config/tracker/config.toml"],
        );
        assert_eq!(
            shared.config(),
            Path::new("/home/u/.config/tracker/config.toml")
        );
        assert_eq!(
            shared.database(),
            Path::new(support).join("tracker.sqlite3")
        );

        let xdg = locate(
            &[("XDG_CONFIG_HOME", "/cfg"), ("XDG_DATA_HOME", "/data")],
            Platform::MacOs,
            &[],
        );
        assert_eq!(xdg.config(), Path::new("/cfg/tracker/config.toml"));
        assert_eq!(
            xdg.database(),
            Path::new(support).join("tracker.sqlite3"),
            "data stays in Application Support unless data_dir says otherwise"
        );
    }

    #[test]
    fn tracker_home_keeps_everything_in_one_directory() {
        for platform in [Platform::MacOs, Platform::Xdg] {
            let paths = locate(
                &[("TRACKER_HOME", "/t"), ("XDG_CONFIG_HOME", "/cfg")],
                platform,
                &[],
            );
            assert_eq!(paths, StorePaths::new("/t"));
        }
    }

    #[test]
    fn data_dir_in_the_config_moves_the_data() {
        let temp = tempfile::tempdir().expect("temp");
        let config_dir = temp.path().join("cfg");
        std::fs::create_dir_all(&config_dir).expect("mkdir");
        let paths = StorePaths {
            config_dir: config_dir.clone(),
            data_dir: temp.path().join("default"),
        };
        let home = Path::new("/home/u");

        assert_eq!(
            paths
                .clone()
                .with_configured_data_dir(home)
                .expect("no file"),
            paths
        );
        for (value, expected) in [
            ("~/.local/share/tracker", "/home/u/.local/share/tracker"),
            ("/srv/tracker", "/srv/tracker"),
        ] {
            std::fs::write(
                paths.config(),
                format!("schema_version = 1\ndata_dir = \"{value}\"\n"),
            )
            .expect("write");
            let moved = paths
                .clone()
                .with_configured_data_dir(home)
                .expect("data_dir");
            assert_eq!(moved.home(), Path::new(expected));
            assert_eq!(moved.config(), paths.config(), "the config stays put");
        }
        std::fs::write(
            paths.config(),
            "schema_version = 1\ndata_dir = \"relative\"\n",
        )
        .expect("write");
        assert!(matches!(
            paths.clone().with_configured_data_dir(home),
            Err(Error::Config(_))
        ));
    }

    #[test]
    fn a_legacy_config_moves_to_the_config_directory_once() {
        let temp = tempfile::tempdir().expect("temp");
        let legacy = temp.path().join("data/config.toml");
        let config = temp.path().join("cfg/tracker/config.toml");
        std::fs::create_dir_all(legacy.parent().expect("parent")).expect("mkdir");
        std::fs::write(&legacy, "schema_version = 1\n").expect("write");

        move_legacy_config(&legacy, &config).expect("move");
        assert!(!legacy.exists());
        assert_eq!(
            std::fs::read_to_string(&config).expect("read"),
            "schema_version = 1\n"
        );

        // A config already in place is never replaced.
        std::fs::write(&legacy, "old").expect("write");
        move_legacy_config(&legacy, &config).expect("move");
        assert_eq!(
            std::fs::read_to_string(&config).expect("read"),
            "schema_version = 1\n"
        );
        assert!(legacy.exists(), "left for the user to remove");
    }
}
