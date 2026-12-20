//! The TUI's state and how input changes it, kept apart from drawing so it
//! can be tested without a terminal.

use ratatui::crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
use tracker_app::Context;

pub struct App {
    pub context: Context,
    quit: bool,
}

impl App {
    /// Opens the store the CLI would use.
    pub fn open() -> anyhow::Result<Self> {
        Ok(Self::new(Context::open()?))
    }

    pub fn new(context: Context) -> Self {
        Self {
            context,
            quit: false,
        }
    }

    pub fn should_quit(&self) -> bool {
        self.quit
    }

    pub fn handle(&mut self, event: Event) -> anyhow::Result<()> {
        let Event::Key(key) = event else {
            return Ok(());
        };
        if key.kind != KeyEventKind::Press {
            return Ok(());
        }
        match key.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.quit = true;
            }
            _ => {}
        }
        Ok(())
    }
}
