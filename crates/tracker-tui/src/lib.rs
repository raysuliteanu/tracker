//! Tracker's terminal UI (M3, ADR 0012): a ratatui front end over
//! `tracker-app`, hosted by the `tracker` binary as `tracker tui` and
//! `tracker-tui`. It has no rules of its own; every change goes through the
//! same library calls as the CLI.

mod actions;
mod app;
mod detail;
mod filters;
mod form;
mod input;
mod keys;
mod modal;
mod theme;
mod ui;

use std::io::IsTerminal as _;

use ratatui::crossterm::{
    event::{self, DisableMouseCapture, EnableMouseCapture},
    execute,
};
use tracker_app::AppError;

pub use app::App;

/// The smallest terminal the three columns fit in (design: "Layout").
pub const MIN_WIDTH: u16 = 100;
pub const MIN_HEIGHT: u16 = 24;

/// How long to wait for input before checking the store for outside changes.
const POLL: std::time::Duration = std::time::Duration::from_millis(500);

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
    // ratatui::init restores the terminal on panic as well as on return;
    // this hook, run first, gives the mouse back too.
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(std::io::stdout(), DisableMouseCapture);
        hook(info);
    }));
    let mut terminal = ratatui::try_init()?;
    execute!(std::io::stdout(), EnableMouseCapture)?;
    let result = (|| -> anyhow::Result<()> {
        while !app.should_quit() {
            if let Some(notes) = app.wants_editor() {
                // The editor needs the terminal back; no write lock is held.
                execute!(std::io::stdout(), DisableMouseCapture)?;
                ratatui::restore();
                let result = tracker_app::notes::edit_in_editor(&notes);
                terminal = ratatui::try_init()?;
                execute!(std::io::stdout(), EnableMouseCapture)?;
                terminal.clear()?;
                app.finish_editor(result);
            }
            app.area = terminal.size()?.into();
            terminal.draw(|frame| ui::render(frame, &app))?;
            if event::poll(POLL)? {
                app.handle(event::read()?)?;
            } else if let Err(error) = app.refresh_if_changed() {
                // Shown rather than fatal, so a busy store does not end the TUI.
                app.message = Some(app::Message::Error(format!("{error:#}")));
            }
        }
        Ok(())
    })();
    let _ = execute!(std::io::stdout(), DisableMouseCapture);
    ratatui::restore();
    result
}
