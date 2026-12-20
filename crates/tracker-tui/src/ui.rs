//! Drawing the TUI from its state.

use ratatui::{
    Frame,
    layout::{Alignment, Rect},
    widgets::{Block, Paragraph},
};

use crate::{App, MIN_HEIGHT, MIN_WIDTH};

pub fn render(frame: &mut Frame, app: &App) {
    let area = frame.area();
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        render_too_small(frame, area);
        return;
    }
    let _ = app;
    frame.render_widget(Block::bordered().title(" Tracker "), area);
}

fn render_too_small(frame: &mut Frame, area: Rect) {
    let message = format!(
        "Terminal too small: {}×{}, need {MIN_WIDTH}×{MIN_HEIGHT}",
        area.width, area.height
    );
    let y = area.height / 2;
    frame.render_widget(
        Paragraph::new(message).alignment(Alignment::Center),
        Rect::new(area.x, area.y + y, area.width, 1.min(area.height)),
    );
}

#[cfg(test)]
mod tests {
    use ratatui::{Terminal, backend::TestBackend};

    use super::*;

    fn app() -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().expect("temporary directory");
        let store = tracker_store::Store::open(dir.path().join("tracker.db")).expect("store");
        (dir, App::new(tracker_app::Context::with_store(store)))
    }

    #[test]
    fn a_small_terminal_shows_only_the_size_it_needs() {
        let (_dir, app) = app();
        let mut terminal = Terminal::new(TestBackend::new(80, 20)).expect("terminal");
        terminal.draw(|frame| render(frame, &app)).expect("draw");
        let text = terminal.backend().to_string();
        assert!(
            text.contains("Terminal too small: 80×20, need 100×24"),
            "{text}"
        );
    }
}
