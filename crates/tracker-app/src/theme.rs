//! The TUI's colour settings in `config.toml`: `tui_theme` (auto, dark or
//! light) and `tui_colors`, which overrides single roles such as
//! `active=cyan,focus=#00aa00`. Checked here so `tracker config set` rejects a
//! bad value; the TUI turns them into colours.

use std::collections::BTreeMap;

use crate::error::AppError;

/// Which palette the TUI starts from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ThemeMode {
    /// From `COLORFGBG` where the terminal sets it, else dark.
    #[default]
    Auto,
    Dark,
    Light,
}

impl ThemeMode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    /// Auto resolved: a light background when `COLORFGBG` (`fg;bg`, set by
    /// some terminals) names one, else dark.
    pub fn resolve(self, colorfgbg: Option<&str>) -> Self {
        match self {
            Self::Auto => match colorfgbg.and_then(|value| value.rsplit(';').next()) {
                Some("7" | "15") => Self::Light,
                _ => Self::Dark,
            },
            mode => mode,
        }
    }
}

impl std::str::FromStr for ThemeMode {
    type Err = AppError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "auto" => Ok(Self::Auto),
            "dark" => Ok(Self::Dark),
            "light" => Ok(Self::Light),
            _ => Err(AppError::usage(format!(
                "tui_theme must be auto, dark or light, not {value:?}"
            ))),
        }
    }
}

/// The parts of the TUI `tui_colors` can recolour.
pub const ROLES: [&str; 8] = [
    "focus", "selected", "dim", "active", "done", "blocked", "warning", "error",
];

const NAMES: [&str; 17] = [
    "reset",
    "black",
    "red",
    "green",
    "yellow",
    "blue",
    "magenta",
    "cyan",
    "gray",
    "darkgray",
    "lightred",
    "lightgreen",
    "lightyellow",
    "lightblue",
    "lightmagenta",
    "lightcyan",
    "white",
];

/// Parses `role=colour` pairs separated by commas. A colour is one of the
/// terminal's named colours, `#rrggbb`, or a 256-colour index.
pub fn parse_colors(value: &str) -> Result<BTreeMap<String, String>, AppError> {
    let mut colors = BTreeMap::new();
    for pair in value
        .split(',')
        .map(str::trim)
        .filter(|pair| !pair.is_empty())
    {
        let Some((role, color)) = pair.split_once('=') else {
            return Err(AppError::usage(format!(
                "tui_colors takes role=colour pairs, such as active=cyan; not {pair:?}"
            )));
        };
        let (role, color) = (role.trim(), color.trim().to_ascii_lowercase());
        if !ROLES.contains(&role) {
            return Err(AppError::usage(format!(
                "unknown tui_colors role {role:?}; use {}",
                ROLES.join(", ")
            )));
        }
        let hex = color.len() == 7
            && color.starts_with('#')
            && color[1..].bytes().all(|byte| byte.is_ascii_hexdigit());
        if !(hex || NAMES.contains(&color.as_str()) || color.parse::<u8>().is_ok()) {
            return Err(AppError::usage(format!(
                "unknown colour {color:?}; use a name such as cyan or lightblue, #rrggbb, or 0-255"
            )));
        }
        colors.insert(role.to_owned(), color);
    }
    Ok(colors)
}

/// The pairs written back in a stable order.
pub fn format_colors(colors: &BTreeMap<String, String>) -> String {
    colors
        .iter()
        .map(|(role, color)| format!("{role}={color}"))
        .collect::<Vec<_>>()
        .join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_parse_and_auto_follows_colorfgbg() {
        assert_eq!(
            "light".parse::<ThemeMode>().expect("light"),
            ThemeMode::Light
        );
        assert!("blue".parse::<ThemeMode>().is_err());
        assert_eq!(ThemeMode::Auto.resolve(Some("0;15")), ThemeMode::Light);
        assert_eq!(ThemeMode::Auto.resolve(Some("15;0")), ThemeMode::Dark);
        assert_eq!(ThemeMode::Auto.resolve(None), ThemeMode::Dark);
        assert_eq!(ThemeMode::Light.resolve(Some("15;0")), ThemeMode::Light);
    }

    #[test]
    fn colors_parse_names_hex_and_indexes_and_reject_the_rest() {
        let colors = parse_colors("active=Cyan, focus=#00aa00,dim=244").expect("valid");
        assert_eq!(format_colors(&colors), "active=cyan,dim=244,focus=#00aa00");
        assert!(parse_colors("active").is_err());
        assert!(parse_colors("border=red").is_err());
        assert!(parse_colors("active=puce").is_err());
        assert!(parse_colors("active=#12345").is_err());
        assert!(parse_colors("").expect("empty").is_empty());
    }
}
