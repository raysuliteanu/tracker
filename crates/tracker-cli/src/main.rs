//! The `tracker` binary: logging, running the command, and turning errors into
//! messages and exit codes.

use clap::Parser as _;
use tracing::level_filters::LevelFilter;
use tracker_cli::{Cli, error::AppError, terminal_line};

fn main() {
    init_tracing();
    tracing::debug!("tracker logging initialized");
    let cli = Cli::parse();
    // Doctor reports what the warning would say, among its checks. The
    // daemon's stderr is its log, which nobody reads as it ends, so it leaves
    // a warning said once to the next command.
    #[cfg(feature = "sync")]
    let quiet = matches!(
        cli.command,
        Some(
            tracker_cli::cli::Command::Doctor(_)
                | tracker_cli::cli::Command::Daemon(tracker_cli::cli::DaemonCommand::Run)
        )
    );
    let result = tracker_cli::run(cli);
    #[cfg(feature = "sync")]
    if !quiet && let Some(warning) = tracker_cli::sync_warning() {
        eprintln!("{}", terminal_line(&warning));
    }
    if let Err(error) = result {
        if is_broken_pipe(&error) {
            // The reader stopped early, as `head` does: end quietly, with the
            // status a process killed by SIGPIPE has, like `cat`.
            std::process::exit(141);
        }
        let code = AppError::exit_code(&error);
        if code == 1 {
            // A fault in Tracker or its environment: keep the context chain.
            let error = error.context("run tracker command");
            eprintln!("{}", terminal_line(&format!("{error:#}")));
        } else {
            // A problem with what the user asked for, shown as clap shows its
            // own errors, with the command's usage when the input was invalid.
            // Escaped first: it can quote titles and names.
            let message = terminal_line(&format!("{error:#}"));
            match tracker_cli::usage_error(&message).filter(|_| code == 2) {
                Some(rendered) => eprint!("{rendered}"),
                None => eprintln!("error: {message}"),
            }
        }
        std::process::exit(code);
    }
}

fn init_tracing() {
    let level = match std::env::var("TRACKER_LOG").as_deref() {
        Ok("debug") => LevelFilter::DEBUG,
        _ => LevelFilter::WARN,
    };

    tracing_subscriber::fmt()
        .with_max_level(level)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_target(false)
        .without_time()
        .init();
}

fn is_broken_pipe(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        let kind = cause
            .downcast_ref::<std::io::Error>()
            .map(std::io::Error::kind)
            .or_else(|| {
                cause
                    .downcast_ref::<serde_json::Error>()
                    .and_then(serde_json::Error::io_error_kind)
            });
        kind == Some(std::io::ErrorKind::BrokenPipe)
    })
}
