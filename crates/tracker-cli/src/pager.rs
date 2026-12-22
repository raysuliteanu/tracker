//! Paging long human-readable results, as git does (TRK-69). Output written
//! with `outln!` goes to the pager while one runs, else to stdout.

use std::{
    io::{IsTerminal as _, Write},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{Mutex, PoisonError},
};

/// `less` exits at once when the output fits on one screen (`-F`), keeps
/// colours (`-R`) and leaves the output on screen (`-X`).
const DEFAULT_PAGER: &str = "less -FRX";

static PAGER_INPUT: Mutex<Option<ChildStdin>> = Mutex::new(None);

/// Where `outln!` writes.
struct Out;

impl Write for Out {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut pager = PAGER_INPUT.lock().unwrap_or_else(PoisonError::into_inner);
        match pager.as_mut() {
            Some(input) => input.write(buf),
            None => std::io::stdout().write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let mut pager = PAGER_INPUT.lock().unwrap_or_else(PoisonError::into_inner);
        match pager.as_mut() {
            Some(input) => input.flush(),
            None => std::io::stdout().flush(),
        }
    }
}

/// Writes one line of text output, escaped (see `outln!`), to the pager if
/// one runs, else to stdout.
pub(crate) fn write_line(line: std::fmt::Arguments<'_>) -> std::io::Result<()> {
    let mut line = crate::terminal_line(&line.to_string());
    line.push('\n');
    Out.write_all(line.as_bytes())
}

/// A running pager. Its input closes when it is finished.
pub(crate) struct Pager {
    child: Child,
}

impl Pager {
    /// Starts the pager if stdout is a terminal and one is configured:
    /// `TRACKER_PAGER`, else `PAGER`, else `less -FRX`. An empty command or
    /// `cat` turns paging off. If the pager cannot start, output goes to
    /// stdout as usual.
    pub(crate) fn start() -> Option<Self> {
        if !std::io::stdout().is_terminal() {
            return None;
        }
        let command = match std::env::var("TRACKER_PAGER").or_else(|_| std::env::var("PAGER")) {
            Ok(command) => command,
            // Without less, the output would be lost to a missing command.
            Err(_) if on_path("less") => DEFAULT_PAGER.to_owned(),
            Err(_) => return None,
        };
        let command = command.trim();
        if command.is_empty() || command == "cat" {
            return None;
        }
        // Through the shell, so a pager setting with arguments works.
        let mut child = Command::new("sh")
            .args(["-c", command])
            .stdin(Stdio::piped())
            .spawn()
            .ok()?;
        let input = child.stdin.take()?;
        *PAGER_INPUT.lock().unwrap_or_else(PoisonError::into_inner) = Some(input);
        Some(Self { child })
    }

    /// Closes the pager's input and waits for the reader to quit.
    pub(crate) fn finish(mut self) {
        PAGER_INPUT
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let _ = self.child.wait();
    }
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|directory| directory.join(program).is_file())
    })
}
