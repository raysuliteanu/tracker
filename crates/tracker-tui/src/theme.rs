//! Colour, used sparingly and on the terminal's own palette so light and dark
//! themes both work (design: "Colour"). `NO_COLOR` turns it off.

use ratatui::style::{Color, Modifier, Style};
use tracker_core::TaskStatus;

pub struct Theme {
    color: bool,
}

impl Theme {
    pub fn from_env() -> Self {
        Self {
            color: std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty()),
        }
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
            self.fg(Color::Green).add_modifier(Modifier::BOLD)
        } else {
            self.dim()
        }
    }

    /// The highlighted row; without colour, reversed so it still shows.
    pub fn selected(&self, focused: bool) -> Style {
        match (self.color, focused) {
            (true, true) => Style::default().bg(Color::Blue).fg(Color::White),
            (true, false) => Style::default().bg(Color::DarkGray),
            (false, _) => Style::default().add_modifier(Modifier::REVERSED),
        }
    }

    pub fn dim(&self) -> Style {
        if self.color {
            Style::default().fg(Color::DarkGray)
        } else {
            Style::default().add_modifier(Modifier::DIM)
        }
    }

    pub fn active(&self) -> Style {
        self.fg(Color::Yellow).add_modifier(Modifier::BOLD)
    }

    pub fn status(&self, status: TaskStatus) -> Style {
        match status {
            TaskStatus::Active => self.fg(Color::Yellow),
            TaskStatus::Done => self.fg(Color::Green),
            TaskStatus::Cancelled => self.dim(),
            _ => Style::default(),
        }
    }

    pub fn blocked(&self) -> Style {
        self.fg(Color::Red)
    }

    pub fn warning(&self) -> Style {
        self.fg(Color::Yellow)
    }

    pub fn error(&self) -> Style {
        self.fg(Color::Red)
    }
}
