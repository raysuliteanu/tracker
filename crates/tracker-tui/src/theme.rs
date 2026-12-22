//! Colour, used sparingly on the terminal's own palette (design: "Colour").
//! `tui_theme` picks a palette for a dark or light background, `tui_colors`
//! recolours single roles, and `NO_COLOR` turns colour off whatever they say
//! (TRK-178).

use std::collections::BTreeMap;

use ratatui::style::{Color, Modifier, Style};
use tracker_app::theme::ThemeMode;
use tracker_core::TaskStatus;

/// The colour of each role the TUI draws with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Palette {
    focus: Color,
    selected: Color,
    dim: Color,
    active: Color,
    done: Color,
    blocked: Color,
    warning: Color,
    error: Color,
}

impl Palette {
    fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            // Yellow and light grey vanish on a light background.
            ThemeMode::Light => Self {
                focus: Color::Green,
                selected: Color::Blue,
                dim: Color::DarkGray,
                active: Color::Magenta,
                done: Color::Green,
                blocked: Color::Red,
                warning: Color::Magenta,
                error: Color::Red,
            },
            ThemeMode::Dark | ThemeMode::Auto => Self {
                focus: Color::Green,
                selected: Color::Blue,
                dim: Color::DarkGray,
                active: Color::Yellow,
                done: Color::Green,
                blocked: Color::Red,
                warning: Color::Yellow,
                error: Color::Red,
            },
        }
    }

    fn with(mut self, overrides: &BTreeMap<String, String>) -> Self {
        for (role, value) in overrides {
            let Ok(color) = value.parse::<Color>() else {
                continue;
            };
            let slot = match role.as_str() {
                "focus" => &mut self.focus,
                "selected" => &mut self.selected,
                "dim" => &mut self.dim,
                "active" => &mut self.active,
                "done" => &mut self.done,
                "blocked" => &mut self.blocked,
                "warning" => &mut self.warning,
                "error" => &mut self.error,
                _ => continue,
            };
            *slot = color;
        }
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    color: bool,
    mode: ThemeMode,
    palette: Palette,
}

impl Default for Theme {
    fn default() -> Self {
        Self::new(true, ThemeMode::Dark, &BTreeMap::new())
    }
}

impl Theme {
    /// `mode` resolved to dark or light; `overrides` from `tui_colors`.
    pub fn new(color: bool, mode: ThemeMode, overrides: &BTreeMap<String, String>) -> Self {
        Self {
            color,
            mode,
            palette: Palette::for_mode(mode).with(overrides),
        }
    }

    /// From `config.toml`, `COLORFGBG` and `NO_COLOR`. A config that cannot be
    /// read gives the default palette, as the CLI's date format does.
    pub fn load() -> Self {
        let config = tracker_store::StorePaths::discover()
            .ok()
            .and_then(|paths| tracker_app::config::Config::load(&paths).ok())
            .unwrap_or_default();
        let color = std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty());
        let mode = config
            .tui_theme()
            .resolve(std::env::var("COLORFGBG").ok().as_deref());
        Self::new(color, mode, &config.tui_colors().unwrap_or_default())
    }

    fn fg(&self, color: Color) -> Style {
        if self.color {
            Style::default().fg(color)
        } else {
            Style::default()
        }
    }

    pub fn border(&self, focused: bool) -> Style {
        if focused {
            self.fg(self.palette.focus).add_modifier(Modifier::BOLD)
        } else {
            self.dim()
        }
    }

    /// The highlighted row; without colour, reversed so it still shows.
    pub fn selected(&self, focused: bool) -> Style {
        if !self.color {
            return Style::default().add_modifier(Modifier::REVERSED);
        }
        match (focused, self.mode) {
            (true, _) => Style::default().bg(self.palette.selected).fg(Color::White),
            (false, ThemeMode::Light) => Style::default().bg(Color::Gray).fg(Color::Black),
            // White, or dim text would be dark grey on dark grey.
            (false, _) => Style::default().bg(Color::DarkGray).fg(Color::White),
        }
    }

    pub fn dim(&self) -> Style {
        if self.color {
            Style::default().fg(self.palette.dim)
        } else {
            Style::default().add_modifier(Modifier::DIM)
        }
    }

    pub fn active(&self) -> Style {
        self.fg(self.palette.active).add_modifier(Modifier::BOLD)
    }

    pub fn status(&self, status: TaskStatus) -> Style {
        match status {
            TaskStatus::Active => self.fg(self.palette.active),
            TaskStatus::Done => self.fg(self.palette.done),
            TaskStatus::Cancelled => self.dim(),
            _ => Style::default(),
        }
    }

    pub fn blocked(&self) -> Style {
        self.fg(self.palette.blocked)
    }

    pub fn warning(&self) -> Style {
        self.fg(self.palette.warning)
    }

    pub fn error(&self) -> Style {
        self.fg(self.palette.error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_avoids_yellow_and_overrides_win() {
        let none = BTreeMap::new();
        let dark = Theme::new(true, ThemeMode::Dark, &none);
        let light = Theme::new(true, ThemeMode::Light, &none);
        assert_eq!(dark.active().fg, Some(Color::Yellow));
        assert_eq!(light.active().fg, Some(Color::Magenta));
        assert_eq!(light.warning().fg, Some(Color::Magenta));

        let overrides =
            tracker_app::theme::parse_colors("active=cyan,focus=#00aa00").expect("valid colours");
        let custom = Theme::new(true, ThemeMode::Light, &overrides);
        assert_eq!(custom.active().fg, Some(Color::Cyan));
        assert_eq!(custom.border(true).fg, Some(Color::Rgb(0, 0xaa, 0)));
    }

    #[test]
    fn no_color_wins_over_any_palette() {
        let overrides = tracker_app::theme::parse_colors("active=cyan").expect("valid colours");
        let plain = Theme::new(false, ThemeMode::Light, &overrides);
        assert_eq!(plain.active().fg, None);
        assert_eq!(plain.error().fg, None);
        assert!(
            plain
                .selected(true)
                .add_modifier
                .contains(Modifier::REVERSED)
        );
    }
}
