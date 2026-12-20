//! Tracker's terminal UI (M3, ADR 0012): a ratatui front end over
//! `tracker-app`, hosted by the `tracker` binary as `tracker tui` and
//! `tracker-tui`. It has no rules of its own; every change goes through the
//! same library calls as the CLI.

mod app;
mod detail;
mod keys;
mod theme;
mod ui;

use std::io::IsTerminal as _;

use ratatui::crossterm::event;
use tracker_app::AppError;

pub use app::App;

/// The smallest terminal the three columns fit in (design: "Layout").
pub const MIN_WIDTH: u16 = 100;
pub const MIN_HEIGHT: u16 = 24;

/// Runs the TUI until the user quits. Refuses to start without a terminal,
/// since scripts should use the CLI (AC-22).
pub fn run() -> anyhow::Result<()> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Err(AppError::usage(
            "the TUI needs a terminal; in scripts, use tracker's other commands",
        )
        .into());
    }
    let mut app = App::open()?;
    // ratatui::init restores the terminal on panic as well as on return.
    let mut terminal = ratatui::try_init()?;
    let result = (|| -> anyhow::Result<()> {
        while !app.should_quit() {
            terminal.draw(|frame| ui::render(frame, &app))?;
            app.handle(event::read()?)?;
        }
        Ok(())
    })();
    ratatui::restore();
    result
}
