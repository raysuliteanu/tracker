//! The `tracker` command line and the binaries built from it: `tracker` and,
//! with the `tui` feature, `tracker-tui`. Commands parse their arguments and
//! print; what they do lives in `tracker-app` (ADR 0012). With the `sync`
//! feature it also holds the sync commands and the daemon process.

/// `println!` that returns the write error, so a reader that closed the pipe
/// ends the command quietly instead of panicking (see `main`).
macro_rules! outln {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        writeln!($crate::pager::out(), $($arg)*)
    }};
}

/// `print!` that returns the write error; see `outln!`.
#[allow(unused_macros)]
macro_rules! out {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        write!($crate::pager::out(), $($arg)*)
    }};
}

pub mod app;
pub mod cli;
#[cfg(feature = "sync")]
mod daemon;
pub mod output;
mod pager;
#[cfg(feature = "sync")]
mod sync;

pub use app::run;
#[cfg(feature = "tui")]
pub use app::run_tui;
pub use cli::Cli;
#[cfg(feature = "sync")]
pub use sync::warning as sync_warning;
// The shared application layer (ADR 0012), under the paths the CLI used
// before it moved.
use tracker_app::{config, context, dates, ids, people, projects, recurrence, tasks};
pub use tracker_app::{error, export};

/// `message` as clap reports invalid input for the subcommand this process
/// was invoked with: the error, the usage, and where to find help.
pub fn usage_error(message: &str) -> Option<String> {
    use clap::CommandFactory as _;

    let mut command = Cli::command();
    command.build();
    let matches = command
        .clone()
        .try_get_matches_from(std::env::args_os())
        .ok()?;
    let mut invoked = &mut command;
    let mut current = &matches;
    while let Some((name, next)) = current.subcommand() {
        invoked = invoked.find_subcommand_mut(name)?;
        current = next;
    }
    Some(
        invoked
            .error(clap::error::ErrorKind::InvalidValue, message)
            .render()
            .to_string(),
    )
}
