//! `tracker-tui`: the same as `tracker tui`, for people who would rather not
//! type the subcommand (ADR 0012).

use tracker_cli::error::AppError;

fn main() {
    let version = match env!("GIT_SHA") {
        "unknown" => env!("CARGO_PKG_VERSION").to_owned(),
        sha => format!("{} ({sha})", env!("CARGO_PKG_VERSION")),
    };
    // Only --help and --version; clap rejects anything else with exit code 2.
    clap::Command::new("tracker-tui")
        .about("Open Tracker's terminal UI, the same as `tracker tui`")
        .version(&*version.leak())
        .get_matches();
    let result = tracker_cli::run_tui();
    // As `tracker` does after every command, so a warning said once, such as
    // that this device was removed, is not lost.
    #[cfg(feature = "sync")]
    if let Some(warning) = tracker_cli::sync_warning() {
        eprintln!("{}", tracker_cli::terminal_line(&warning));
    }
    if let Err(error) = result {
        eprintln!(
            "error: {}",
            tracker_cli::terminal_line(&format!("{error:#}"))
        );
        std::process::exit(AppError::exit_code(&error));
    }
}
